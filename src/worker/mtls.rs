//! 私有 CA 只用于内部 RPC，不能让其他出站请求携带 Worker 身份。
use openssl::ssl::{Ssl, SslAcceptor, SslFiletype, SslMethod, SslVerifyMode};
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_openssl::SslStream;

fn dir() -> Option<PathBuf> {
    std::env::var_os("OPENSANDBOX_WORKER_MTLS").map(PathBuf::from)
}

pub(crate) fn client() -> anyhow::Result<Option<reqwest::Client>> {
    let Some(path) = dir() else { return Ok(None) };
    // 整目录通过符号链接原子切换，新请求自动加载新证书，已升级的隧道自然结束。
    let path = path.canonicalize()?;
    let ca = reqwest::Certificate::from_pem_bundle(&fs::read(path.join("ca.pem"))?)?;
    anyhow::ensure!(!ca.is_empty(), "missing worker CA");
    let pem = fs::read(path.join("client.pem"))?;
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .http1_only()
        .tls_built_in_root_certs(false)
        .identity(reqwest::Identity::from_pem(&pem)?)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(200))
        .connect_timeout(Duration::from_secs(3));
    for cert in ca {
        builder = builder.add_root_certificate(cert);
    }
    Ok(Some(builder.build()?))
}

fn acceptor(path: &Path) -> anyhow::Result<SslAcceptor> {
    let path = path.canonicalize()?;
    let mut tls = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    tls.set_certificate_chain_file(path.join("server.pem"))?;
    tls.set_private_key_file(path.join("server.key"), SslFiletype::PEM)?;
    tls.check_private_key()?;
    tls.set_ca_file(path.join("ca.pem"))?;
    tls.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
    Ok(tls.build())
}

type Stream = SslStream<TcpStream>;
struct Listener {
    socket: TcpListener,
    path: PathBuf,
    pending: JoinSet<Option<(Stream, SocketAddr)>>,
}
impl axum::serve::Listener for Listener {
    type Io = Stream;
    type Addr = SocketAddr;
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    async fn accept(&mut self) -> (Stream, SocketAddr) {
        loop {
            tokio::select! {
                Some(done) = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Ok(Some(connection)) = done {return connection;}
                }
                conn = self.socket.accept(), if self.pending.len() < 64 => {
                    let Ok((socket,addr)) = conn else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    // 失败或超时的握手也唤醒接收循环，防止全部并发槽位同时失效后停止接单。
                    let path = self.path.clone();
                    self.pending.spawn(async move {
                        let Ok(Ok(tls)) = tokio::task::spawn_blocking(move || acceptor(&path)).await else {
                            tracing::error!("worker certificate unavailable");
                            return None;
                        };
                        let ssl = Ssl::new(tls.context()).ok()?;
                        let mut stream = SslStream::new(ssl,socket).ok()?;
                        let handshake = std::pin::Pin::new(&mut stream).accept();
                        tokio::time::timeout(Duration::from_secs(4),handshake).await.ok()?.ok()?;
                        Some((stream,addr))
                    });
                }
            }
        }
    }
}
pub(super) async fn serve(socket: TcpListener, app: axum::Router) -> anyhow::Result<()> {
    if let Some(path) = dir() {
        acceptor(&path)?;
        axum::serve(
            Listener {
                socket,
                path,
                pending: JoinSet::new(),
            },
            app,
        )
        .with_graceful_shutdown(super::shutdown())
        .await?;
    } else {
        axum::serve(socket, app)
            .with_graceful_shutdown(super::shutdown())
            .await?;
    }
    Ok(())
}
