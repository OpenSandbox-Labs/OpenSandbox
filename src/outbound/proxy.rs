//! 每条客体连接单独鉴权，上游连接按沙箱和已核准地址复用。CONNECT 在网关终止 TLS，绝不直接透传 TCP。
use super::policy::{allowed_port, transform};
use crate::{
    model::{id, now},
    store::Store,
};
use axum::body::Body;
use axum::http::uri::Authority;
use futures_util::{StreamExt, TryStreamExt};
use http_body_util::{BodyExt, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, Version, body::Incoming, header, server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::{
    convert::Infallible,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite};

#[path = "private.rs"]
mod private;

struct Target {
    host: String,
    port: u16,
    addr: SocketAddr,
}

pub(super) fn public(ip: Ipv4Addr) -> bool {
    #[cfg(test)]
    if ip == Ipv4Addr::LOCALHOST {
        return true;
    }
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [192, 0, 0, _]
                | [192, 88, 99, _]
                | [198, 18..=19, ..]
                | [168, 63, 129, 16]
        )
}

fn authority(a: &Authority, default: u16) -> Option<(String, u16)> {
    let host = a.host().to_ascii_lowercase();
    let port = a.port_u16().unwrap_or(default);
    // 排除 userinfo、空端口、非规范数字 IP 等解析器间存在歧义的写法。
    if port == 0
        || !(a.as_str().eq_ignore_ascii_case(&host)
            || a.as_str().eq_ignore_ascii_case(&format!("{host}:{port}")))
        || host.ends_with('.')
        || url::Host::parse(&host).ok()?.to_string() != host
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    {
        return None;
    }
    Some((host, port))
}

fn host_header(req: &Request<Incoming>, default: u16) -> Option<(String, u16)> {
    let mut values = req.headers().get_all(header::HOST).iter();
    let a = values.next()?.to_str().ok()?.parse().ok()?;
    if values.next().is_some() {
        return None;
    }
    authority(&a, default)
}

async fn resolve(req: &Request<Incoming>, net: &Value) -> Option<Target> {
    let connect = req.method() == Method::CONNECT;
    let uri = req.uri();
    if req.version() != Version::HTTP_11
        || (if connect {
            uri.scheme().is_some()
                || uri.path_and_query().is_some()
                || req.headers().contains_key(header::TRANSFER_ENCODING)
                || req.headers().contains_key(header::CONTENT_LENGTH)
        } else {
            uri.scheme_str() != Some("http")
        })
    {
        return None;
    }
    let (host, port) = authority(uri.authority()?, if connect { 0 } else { 80 })?;
    if host_header(req, if connect { 443 } else { 80 })? != (host.clone(), port) {
        return None;
    }
    // 一次解析后固定连接地址，保留原域名用于上游 TLS 和 Host。
    let addr = tokio::net::lookup_host((host.as_str(),port)).await.ok()?.find(|addr| {
        matches!(addr,SocketAddr::V4(a) if public(*a.ip()) && allowed_port(net,&host,*a.ip(),port))
    })?;
    Some(Target { host, port, addr })
}

fn strip(headers: &mut HeaderMap) {
    let nominated: Vec<header::HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "transfer-encoding",
        "trailer",
        "te",
        "upgrade",
        "expect",
    ] {
        headers.remove(name);
    }
}

fn status(code: u16) -> Response<Body> {
    Response::builder()
        .status(code)
        .body(Body::empty())
        .unwrap()
}

type Upgrade = Mutex<Option<(hyper::upgrade::OnUpgrade, reqwest::Response)>>;
type PoolKey = (String, String, String, SocketAddr, bool, bool, bool);
static CLIENTS: LazyLock<Mutex<std::collections::VecDeque<(PoolKey, reqwest::Client)>>> =
    LazyLock::new(Default::default);

fn client(
    team: &str,
    sid: &str,
    target: &Target,
    tls: bool,
    skip: bool,
    ws: bool,
) -> reqwest::Result<reqwest::Client> {
    // 逐请求重新解析和授权，禁止跨租户、实例、IP 或证书策略复用连接。
    let key = (
        team.to_owned(),
        sid.to_owned(),
        target.host.clone(),
        target.addr,
        tls,
        skip,
        ws,
    );
    let mut clients = CLIENTS.lock().unwrap();
    if let Some(i) = clients.iter().position(|(k, _)| k == &key) {
        let entry = clients.remove(i).unwrap();
        clients.push_front(entry);
        return Ok(clients[0].1.clone());
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&target.host, target.addr)
        .danger_accept_invalid_certs(skip)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(150))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(4);
    // 普通 HTTPS 通过 ALPN 协商 h2，WebSocket 仅允许 HTTP/1.1 握手。
    if ws {
        builder = builder.http1_only();
    }
    let client = builder.build()?;
    clients.push_front((key, client.clone()));
    clients.truncate(128);
    Ok(client)
}

fn websocket(h: &HeaderMap) -> bool {
    h.get_all(header::UPGRADE).iter().count() == 1
        && h.get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && h.get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
}

fn upgrade_headers(h: &mut HeaderMap) {
    h.insert(
        header::CONNECTION,
        header::HeaderValue::from_static("Upgrade"),
    );
    h.insert(
        header::UPGRADE,
        header::HeaderValue::from_static("websocket"),
    );
}

async fn pipe(
    mut r: impl AsyncRead + Unpin,
    mut w: impl AsyncWrite + Unpin,
    session: &Session,
    net: &Value,
    upload: bool,
) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0; 32768];
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            w.shutdown().await?;
            return Ok(());
        }
        super::meter::charge(session, net, upload, n)
            .await
            .map_err(|_| anyhow::anyhow!("出网额度不足"))?;
        w.write_all(&buf[..n]).await?;
    }
}

async fn forward(
    session: &Session,
    upgrade: &Upgrade,
    mut req: Request<Incoming>,
    net: &Value,
    target: &Target,
    tls: bool,
) -> Result<Response<Body>, u16> {
    let Target { host, port, .. } = target;
    if req.version() != Version::HTTP_11
        || matches!(*req.method(), Method::CONNECT | Method::TRACE)
        || (tls
            && (req.uri().authority().is_some()
                || req.uri().scheme().is_some()
                || host_header(&req, 443) != Some((host.clone(), *port))))
    {
        return Err(403);
    }
    let ws = websocket(req.headers());
    if ws && (req.method() != Method::GET || !hyper::body::Body::is_end_stream(req.body())) {
        return Err(400);
    }
    let downstream = ws.then(|| hyper::upgrade::on(&mut req));
    let (mut parts, body) = req.into_parts();
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    if !path.starts_with('/') || path.contains('\\') {
        return Err(400);
    }
    let scheme = if tls { "https" } else { "http" };
    let Ok(mut url) = url::Url::parse(&format!("{scheme}://{host}:{port}{path}")) else {
        return Err(400);
    };
    if url.host_str() != Some(host.as_str()) || url.port_or_known_default() != Some(*port) {
        return Err(403);
    }
    // 在策略执行前清理逐跳字段，重新计算消息边界，丢弃客户端 trailers。
    let headers = &mut parts.headers;
    strip(headers);
    headers.remove(header::HOST);
    headers.remove(header::CONTENT_LENGTH);
    let Ok(skip) = transform(
        net,
        host,
        *port,
        (tls && !ws && *port == 443).then_some((&parts.method, path)),
        headers,
    ) else {
        return Err(403);
    };
    // 托管令牌仅可发往绑定的、校验证书的 HTTPS 上游。
    if (!tls || skip || *port != 443)
        && net["_m2m"].as_object().is_some_and(|r| {
            r.keys().any(|k| {
                k.split(':')
                    .next()
                    .is_some_and(|h| h.eq_ignore_ascii_case(host))
            })
        })
    {
        return Err(403);
    }

    let accept = if ws {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let key = headers.get("sec-websocket-key").ok_or(400u16)?.as_bytes();
        if STANDARD.decode(key).map_err(|_| 400u16)?.len() != 16
            || headers
                .get("sec-websocket-version")
                .is_none_or(|v| v != "13")
        {
            return Err(400);
        }
        let hash = openssl::sha::sha1(&[key, b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"].concat());
        upgrade_headers(headers);
        Some(STANDARD.encode(hash))
    } else {
        None
    };
    let meter = Arc::new((session.clone(), net.clone()));
    // 重签依赖完整正文摘要，保留 16 MiB 上限。普通上传逐块计量并由上游反压。
    let body = if net["rules"].get(super::resign::RULE).is_some() {
        let bytes = Limited::new(body, 16 * 1024 * 1024)
            .collect()
            .await
            .map_err(|_| 413u16)?
            .to_bytes();
        super::resign::apply(net, &mut url, &parts.method, headers, &bytes, tls && !skip)
            .map_err(|_| 403u16)?;
        super::meter::charge(session, net, true, bytes.len())
            .await
            .map_err(|_| 503u16)?;
        reqwest::Body::from(bytes)
    } else if hyper::body::Body::is_end_stream(&body) {
        reqwest::Body::from("")
    } else {
        // 只采用 Hyper 校验后的确切长度，避免已知长度的上传被改成分块编码。
        if let Some(n) = hyper::body::Body::size_hint(&body).exact() {
            headers.insert(header::CONTENT_LENGTH, n.into());
        }
        let m = meter.clone();
        reqwest::Body::wrap_stream(body.into_data_stream().then(move |chunk| {
            let m = m.clone();
            async move {
                let bytes = chunk.map_err(|_| std::io::Error::other("upload"))?;
                super::meter::charge(&m.0, &m.1, true, bytes.len())
                    .await
                    .map_err(|_| std::io::Error::other("quota"))?;
                Ok::<_, std::io::Error>(bytes)
            }
        }))
    };
    let Ok(client) = client(&session.1, &session.2, target, tls, skip, ws) else {
        return Ok(status(502));
    };
    let Ok(mut res) = client
        .request(parts.method, url)
        .headers(parts.headers)
        .body(body)
        .send()
        .await
    else {
        return Ok(status(502));
    };
    if res.status() == 101 {
        let Some(downstream) = downstream else {
            return Ok(status(502));
        };
        if !websocket(res.headers())
            || res
                .headers()
                .get("sec-websocket-accept")
                .and_then(|v| v.to_str().ok())
                != accept.as_deref()
        {
            return Ok(status(502));
        }
        let mut out = status(101);
        *out.headers_mut() = res.headers().clone();
        strip(out.headers_mut());
        upgrade_headers(out.headers_mut());
        upgrade.lock().unwrap().replace((downstream, res));
        return Ok(out);
    }
    strip(res.headers_mut());
    let mut out = Response::new(Body::empty());
    *out.status_mut() = res.status();
    *out.headers_mut() = std::mem::take(res.headers_mut());
    *out.body_mut() = Body::from_stream(
        res.bytes_stream()
            .map_err(|_| std::io::Error::other("upstream"))
            .and_then(move |bytes| {
                let m = meter.clone();
                async move {
                    super::meter::charge(&m.0, &m.1, false, bytes.len())
                        .await
                        .map_err(|_| std::io::Error::other("quota"))?;
                    Ok(bytes)
                }
            }),
    );
    Ok(out)
}

type Session = (Store, String, String);

// 只接收规范化的目标和响应码。上游的 403 仍是网关放行，不能用状态码推断策略决定。
async fn audited(
    session: &Session,
    destination: Option<(&str, u16)>,
    result: Result<Response<Body>, u16>,
) -> Response<Body> {
    let (st, team, sid) = session;
    let (action, response) = match result {
        Ok(res) => ("outbound_allowed", res),
        Err(code) => ("outbound_refused", status(code)),
    };
    let host = destination.map_or_else(|| "-".to_owned(), |(host, port)| format!("{host}:{port}"));
    let state = format!("{host} {}", response.status().as_u16());
    // 直接从实例行取租户与模板，避免为每个出网请求反序列化完整配置或锁定实例。
    if sqlx::query(
        "INSERT INTO events(ts,team,sid,template,action,state,ms,rid)
        SELECT $1,team,id,template,$2,$3,0,$4 FROM sessions WHERE team=$5 AND id=$6",
    )
    .bind(now())
    .bind(action)
    .bind(state)
    .bind(id("out"))
    .bind(team)
    .bind(sid)
    .execute(&st.db)
    .await
    .is_err()
    {
        tracing::warn!("出网事件写入失败");
    }
    response
}

pub async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    net: Value,
    ca: &super::tls::Ca,
    session: Session,
) -> anyhow::Result<()> {
    let tunnel = Mutex::new(None);
    let ws = Mutex::new(None);
    let service = service_fn(|mut req: Request<Incoming>| async {
        // 保留内网名字永远不进入公网解析或凭证替换，即使调用者配置了全网放行。
        if let Some(a) = req.uri().authority()
            && a.host()
                .trim_end_matches('.')
                .to_ascii_lowercase()
                .ends_with(".sandbox.internal")
        {
            let Some((host, port)) = authority(a, 80) else {
                return Ok::<_, Infallible>(status(403));
            };
            let result = tokio::time::timeout(
                Duration::from_secs(15),
                private::request(&session, &net, req, &host, port),
            )
            .await
            .unwrap_or(Err(504));
            return Ok(audited(&session, Some((&host, port)), result).await);
        }
        let Some(target) = resolve(&req, &net).await else {
            // 非法 authority 可能含 userinfo，禁止回退到原始请求文本。
            let default = if req.method() == Method::CONNECT {
                0
            } else {
                80
            };
            let dest = req.uri().authority().and_then(|a| authority(a, default));
            return Ok::<_, Infallible>(
                audited(
                    &session,
                    dest.as_ref().map(|(h, p)| (h.as_str(), *p)),
                    Err(403),
                )
                .await,
            );
        };
        if req.method() == Method::CONNECT {
            tunnel
                .lock()
                .unwrap()
                .replace((target, hyper::upgrade::on(&mut req)));
            Ok(status(200))
        } else {
            let result = forward(&session, &ws, req, &net, &target, false).await;
            Ok(audited(&session, Some((&target.host, target.port)), result).await)
        }
    });
    let mut http = http1::Builder::new();
    http.keep_alive(false);
    http.serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await?;
    if let Some((target, upgrade)) = tunnel.into_inner().unwrap() {
        // CONNECT 只建立隧道，成功后记录实际 HTTP 请求，避免同一请求生成两条放行事件。
        let destination = Some((target.host.as_str(), target.port));
        let tls = match ca.accept(TokioIo::new(upgrade.await?), &target.host).await {
            Ok(tls) => tls,
            Err(err) => {
                audited(&session, destination, Ok(status(502))).await;
                return Err(err);
            }
        };
        let inner = service_fn(|req| async {
            let result = forward(&session, &ws, req, &net, &target, true).await;
            Ok::<_, Infallible>(audited(&session, destination, result).await)
        });
        http.serve_connection(TokioIo::new(tls), inner)
            .with_upgrades()
            .await?;
    }
    // 保持在原会话任务内，实例终止或超时会同步关闭双向转发。
    if let Some((down, up)) = ws.into_inner().unwrap() {
        let (dr, dw) = tokio::io::split(TokioIo::new(down.await?));
        let (ur, uw) = tokio::io::split(up.upgrade().await?);
        tokio::try_join!(
            pipe(dr, uw, &session, &net, true),
            pipe(ur, dw, &session, &net, false)
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/outbound/proxy.rs"]
mod tests;
