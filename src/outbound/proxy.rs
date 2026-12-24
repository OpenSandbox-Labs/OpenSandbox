//! 一条连接只转发一次。CONNECT 在网关终止 TLS，绝不直接透传 TCP。
use super::policy::{allowed, transform};
use crate::{
    model::{id, now},
    store::Store,
};
use axum::body::Body;
use axum::http::uri::Authority;
use futures_util::TryStreamExt;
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
    sync::Mutex,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite};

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
        matches!(addr,SocketAddr::V4(a) if public(*a.ip()) && allowed(net,&host,*a.ip()))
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

async fn forward(
    req: Request<Incoming>,
    net: &Value,
    target: &Target,
    tls: bool,
) -> Result<Response<Body>, u16> {
    let Target { host, port, addr } = target;
    if req.version() != Version::HTTP_11
        || matches!(*req.method(), Method::CONNECT | Method::TRACE)
        || (tls
            && (req.uri().authority().is_some()
                || req.uri().scheme().is_some()
                || host_header(&req, 443) != Some((host.clone(), *port))))
    {
        return Err(403);
    }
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
    let Ok(skip) = transform(net, host, *port, headers) else {
        return Err(403);
    };
    let Ok(body) = Limited::new(body, 16 * 1024 * 1024).collect().await else {
        return Err(413);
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
    let body = body.to_bytes();
    super::resign::apply(net, &mut url, &parts.method, headers, &body, tls && !skip)
        .map_err(|_| 403u16)?;
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, *addr)
        .danger_accept_invalid_certs(skip)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
    else {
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
        return Ok(status(502));
    }
    strip(res.headers_mut());
    let mut out = Response::new(Body::empty());
    *out.status_mut() = res.status();
    *out.headers_mut() = std::mem::take(res.headers_mut());
    *out.body_mut() = Body::from_stream(
        res.bytes_stream()
            .map_err(|_| std::io::Error::other("upstream")),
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
    let service = service_fn(|mut req: Request<Incoming>| async {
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
            let result = forward(req, &net, &target, false).await;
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
            let result = forward(req, &net, &target, true).await;
            Ok::<_, Infallible>(audited(&session, destination, result).await)
        });
        http.serve_connection(TokioIo::new(tls), inner).await?;
    }
    Ok(())
}
