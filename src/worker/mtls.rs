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
    sync::mpsc,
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
    tx: mpsc::Sender<(Stream, SocketAddr)>,
    rx: mpsc::Receiver<(Stream, SocketAddr)>,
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
                Some(done)=self.rx.recv()=>return done,
                conn=self.socket.accept(), if self.tx.capacity()>0=>{
                    let Ok((socket,addr))=conn else {tokio::time::sleep(Duration::from_millis(100)).await;continue};
                    // 握手并发受队列许可限制，慢客户端不能阻塞其他节点。
                    let Ok(slot)=self.tx.clone().try_reserve_owned() else {continue};
                    let path=self.path.clone();
                    tokio::spawn(async move {
                        let Ok(Ok(tls))=tokio::task::spawn_blocking(move||acceptor(&path)).await else {tracing::error!("worker certificate unavailable");return};
                        let Ok(mut stream)=Ssl::new(tls.context()).and_then(|s|SslStream::new(s,socket)) else {return};
                        if matches!(tokio::time::timeout(Duration::from_secs(4),std::pin::Pin::new(&mut stream).accept()).await,Ok(Ok(()))){slot.send((stream,addr));}
                    });
                }
            }
        }
    }
}
pub(super) async fn serve(socket: TcpListener, app: axum::Router) -> anyhow::Result<()> {
    if let Some(path) = dir() {
        acceptor(&path)?;
        let (tx, rx) = mpsc::channel(64);
        axum::serve(
            Listener {
                socket,
                path,
                tx,
                rx,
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
