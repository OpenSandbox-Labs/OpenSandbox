use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn upgrade_requires_both_headers_and_single_protocol() {
    let mut headers = HeaderMap::new();
    upgrade_headers(&mut headers);
    assert!(websocket(&headers));
    headers.append(header::UPGRADE, "h2c".parse().unwrap());
    assert!(!websocket(&headers));
    strip(&mut headers);
    assert!(!websocket(&headers));
}

#[tokio::test]
async fn pooled_client_reuses_only_same_session_and_pinned_address() {
    let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = origin.local_addr().unwrap();
    let target = Target {
        host: "pin.invalid".into(),
        port: addr.port(),
        addr,
    };
    let url = format!("http://pin.invalid:{}/", target.port);
    // 域名不可解析，连接成功即说明使用了已核准地址。每个响应返回连接序号。
    let server = tokio::spawn(async move {
        for n in 1..=3 {
            let (mut stream, _) = origin.accept().await.unwrap();
            tokio::spawn(async move {
                loop {
                    let mut buf = Vec::new();
                    while !buf.ends_with(b"\r\n\r\n") {
                        let Ok(byte) = stream.read_u8().await else {
                            return;
                        };
                        buf.push(byte);
                    }
                    stream
                        .write_all(
                            format!("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{n}").as_bytes(),
                        )
                        .await
                        .unwrap();
                }
            });
        }
    });
    for (team, sid, expected) in [
        ("a", "1", "1"),
        ("a", "1", "1"),
        ("a", "2", "2"),
        ("b", "2", "3"),
    ] {
        let actual = client(team, sid, &target, false, false, false)
            .unwrap()
            .get(&url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(actual, expected);
    }
    server.await.unwrap();
}

use serde_json::json;
use tokio::net::{TcpListener, TcpStream};

async fn local_proxy(session: &Session, addr: SocketAddr) -> anyhow::Result<reqwest::Client> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let ca = crate::outbound::tls::Ca::new()?;
    let client = reqwest::Client::builder()
        .http1_only()
        .proxy(reqwest::Proxy::all(format!(
            "http://{}",
            listener.local_addr()?
        ))?)
        .add_root_certificate(reqwest::Certificate::from_pem(&ca.pem()?)?)
        .build()?;
    let session = session.clone();
    // 跳过校验仅限测试用临时自签上游，客体仍校验代理签发的证书。
    let net = json!({"allowOut":["127.0.0.1"],"rules":{(addr.to_string()):[{"transform":{"headers":{"fc.sandbox.network.tls-skip-verify":"true"}}}]}});
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        serve(stream, net, &ca, session).await.unwrap();
    });
    Ok(client)
}

async fn read_head(stream: &mut TcpStream) -> anyhow::Result<String> {
    let mut buf = vec![];
    while !buf.ends_with(b"\r\n\r\n") {
        assert!(buf.len() < 8192);
        buf.push(stream.read_u8().await?);
    }
    Ok(String::from_utf8(buf)?.to_ascii_lowercase())
}

async fn websocket_echo(session: &Session) -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let origin = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        let head = read_head(&mut stream).await?;
        assert!(head.contains("upgrade: websocket"));
        stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n").await?;
        let mut frame = [0; 8];
        stream.read_exact(&mut frame).await?;
        assert_eq!(frame, [0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2]);
        stream.write_all(b"\x81\x02hi").await?;
        Ok::<_, anyhow::Error>(())
    });
    let res = local_proxy(session, addr)
        .await?
        .get(format!("http://{addr}/ws"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await?;
    assert_eq!(res.status(), 101);
    let mut ws = res.upgrade().await?;
    ws.write_all(&[0x81, 0x82, 1, 2, 3, 4, b'h' ^ 1, b'i' ^ 2])
        .await?;
    let mut frame = [0; 4];
    ws.read_exact(&mut frame).await?;
    assert_eq!(&frame, b"\x81\x02hi");
    origin.await??;
    Ok(())
}

async fn upload_and_sse(session: &Session) -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (received, first) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let received = Mutex::new(Some(received));
    let wait = Mutex::new(Some(wait));
    let origin = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        http1::Builder::new()
            .keep_alive(false)
            .serve_connection(
                TokioIo::new(stream),
                service_fn(move |req: Request<Incoming>| {
                    let mut body = req.into_body().into_data_stream();
                    let received = received.lock().unwrap().take().unwrap();
                    let wait = wait.lock().unwrap().take().unwrap();
                    async move {
                        let mut count = 0;
                        let mut signal = Some(received);
                        while let Some(bytes) = body.try_next().await.unwrap() {
                            assert!(bytes.iter().all(|&b| b == 7));
                            count += bytes.len();
                            if let Some(tx) = signal.take() {
                                tx.send(()).unwrap();
                            }
                        }
                        assert_eq!(count, 17 * 1024 * 1024);
                        let (tx, rx) = tokio::sync::mpsc::channel(1);
                        tokio::spawn(async move {
                            tx.send(Ok::<_, Infallible>("data: first\n\n"))
                                .await
                                .unwrap();
                            wait.await.unwrap();
                            tx.send(Ok("data: last\n\n")).await.unwrap();
                        });
                        Ok::<_, Infallible>(
                            Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(Body::from_stream(
                                    tokio_stream::wrappers::ReceiverStream::new(rx),
                                ))
                                .unwrap(),
                        )
                    }
                }),
            )
            .await
    });
    // 首块到达上游后才发送剩余数据，首条事件到达客体后才允许上游结束。
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let uploader = tokio::spawn(async move {
        tx.send(Ok::<_, Infallible>(vec![7u8; 1024 * 1024]))
            .await
            .unwrap();
        first.await.unwrap();
        for _ in 1..17 {
            tx.send(Ok::<_, Infallible>(vec![7u8; 1024 * 1024]))
                .await
                .unwrap();
        }
    });
    let mut res = local_proxy(session, addr)
        .await?
        .post(format!("http://{addr}/stream"))
        .body(reqwest::Body::wrap_stream(
            tokio_stream::wrappers::ReceiverStream::new(rx),
        ))
        .send()
        .await?;
    assert_eq!(res.status(), 200);
    assert_eq!(res.chunk().await?.unwrap(), "data: first\n\n");
    release.send(()).unwrap();
    assert_eq!(res.text().await?, "data: last\n\n");
    uploader.await?;
    origin.await??;
    Ok(())
}

async fn negotiated_h2(session: &Session) -> anyhow::Result<()> {
    use openssl::ssl::{AlpnError, Ssl, SslAcceptor, SslFiletype, SslMethod, select_next_proto};
    let tmp = tempfile::tempdir()?;
    let mut ctx = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    assert!(
        std::process::Command::new("openssl")
            .current_dir(tmp.path())
            .args([
                "req",
                "-new",
                "-x509",
                "-nodes",
                "-newkey",
                "rsa:2048",
                "-days",
                "1",
                "-subj",
                "/CN=localhost",
                "-keyout",
                "key",
                "-out",
                "cert"
            ])
            .output()?
            .status
            .success()
    );
    ctx.set_private_key_file(tmp.path().join("key"), SslFiletype::PEM)?;
    ctx.set_certificate_file(tmp.path().join("cert"), SslFiletype::PEM)?;
    ctx.set_alpn_select_callback(|_, offer| {
        select_next_proto(b"\x02h2", offer).ok_or(AlpnError::ALERT_FATAL)
    });
    let ssl = Ssl::new(ctx.build().context())?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let origin = tokio::spawn(async move {
        let mut tls = tokio_openssl::SslStream::new(ssl, listener.accept().await?.0)?;
        std::pin::Pin::new(&mut tls).accept().await?;
        assert_eq!(tls.ssl().selected_alpn_protocol(), Some(&b"h2"[..]));
        hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(
                TokioIo::new(tls),
                service_fn(|req: Request<Incoming>| async move {
                    assert_eq!(req.version(), Version::HTTP_2);
                    Ok::<_, Infallible>(Response::new(Body::from("negotiated h2")))
                }),
            )
            .await?;
        Ok::<_, anyhow::Error>(())
    });
    let res = local_proxy(session, addr)
        .await?
        .get(format!("https://{addr}/h2"))
        .send()
        .await?;
    assert_eq!(res.text().await?, "negotiated h2");
    origin.abort();
    Ok(())
}

// 在已配置 ./opensandbox test 的测试机运行，额外依赖 openssl CLI。
// OPENSANDBOX_NAMESPACE=opensandbox_test_proxy_$$ cargo test --locked proxy_protocols -- --ignored --nocapture
#[tokio::test]
#[ignore = "需要隔离 PostgreSQL、Redis、测试密钥和 openssl CLI"]
async fn proxy_protocols() -> anyhow::Result<()> {
    assert!(crate::store::scope().starts_with("opensandbox_test_"));
    let session = (
        Store::connect(false).await?,
        "proxy-test".into(),
        id("proxy"),
    );
    tokio::time::timeout(Duration::from_secs(90), async {
        websocket_echo(&session).await?;
        println!("PASS WebSocket 101 双向帧");
        upload_and_sse(&session).await?;
        println!("PASS 17 MiB 分段上传和 SSE 首事件");
        negotiated_h2(&session).await?;
        println!("PASS TLS ALPN 和 HTTP/2 请求");
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
