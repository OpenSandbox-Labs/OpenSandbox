//! 自定义 API 域名与端口域名。证书只在 Rust TLS 入口解密，绑定限定在当前 Team。
use crate::{gateway::Call, model::*, pools, quota, store::*};
use axum::{body::Body, response::IntoResponse};
use hyper_util::rt::TokioIo;
use openssl::{
    asn1::Asn1Time,
    pkey::PKey,
    ssl::{NameType, SniError, Ssl, SslAcceptor, SslMethod, SslVersion},
    x509::X509,
};
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    pin::Pin,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::net::TcpListener;

#[derive(Clone, PartialEq)]
pub struct Binding {
    pub id: String,
    pub cert_hash: String,
    pub team: String,
    pub kind: String,
    pub host: String,
}
struct Server {
    tls: SslAcceptor,
    binding: Binding,
    min: SslVersion,
}
type Routes = Arc<RwLock<HashMap<String, Arc<Server>>>>;
fn tls_version(v: &V) -> SslVersion {
    if v == "1.3" {
        SslVersion::TLS1_3
    } else {
        SslVersion::TLS1_2
    }
}
fn build(
    name: &str,
    chain: &str,
    key: &str,
    min: SslVersion,
) -> anyhow::Result<(SslAcceptor, String)> {
    let mut certificates = X509::stack_from_pem(chain.as_bytes())?.into_iter();
    let cert = certificates
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing certificate"))?;
    let at = Asn1Time::days_from_now(0)?;
    anyhow::ensure!(
        cert.not_before() <= at.as_ref() && cert.not_after() > at.as_ref(),
        "expired"
    );
    let san = cert
        .subject_alt_names()
        .ok_or_else(|| anyhow::anyhow!("missing SAN"))?;
    anyhow::ensure!(
        san.iter()
            .any(|e| e.dnsname().is_some_and(|s| s.eq_ignore_ascii_case(name))),
        "SAN mismatch"
    );
    let private = PKey::private_key_from_pem_passphrase(key.as_bytes(), b"")?;
    let mut ctx = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    ctx.set_min_proto_version(Some(min))?;
    if name.starts_with("*.") {
        // 仅数据域协商 HTTP/2，gRPC 的 authority 仍须与本次 TLS SNI 一致。
        ctx.set_alpn_select_callback(|_, offered| {
            openssl::ssl::select_next_proto(b"\x02h2\x08http/1.1", offered)
                .ok_or(openssl::ssl::AlpnError::NOACK)
        });
    }
    ctx.set_certificate(&cert)?;
    for c in certificates {
        ctx.add_extra_chain_cert(c)?;
    }
    ctx.set_private_key(&private)?;
    ctx.check_private_key()?;
    Ok((ctx.build(), cert.not_after().to_string()))
}
fn valid_host(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|p| {
            (1..=63).contains(&p.len())
                && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                && !p.starts_with('-')
                && !p.ends_with('-')
        })
}
pub async fn bind(c: &Call) -> Result<V> {
    let b = c.body()?;
    let name = label(&b, "name", 255)?.to_ascii_lowercase();
    let kind = if name.starts_with("*.") {
        "data"
    } else {
        "control"
    };
    if !valid_host(name.trim_start_matches("*.")) || name.matches('*').count() > 1 {
        return Err(Fault::bad("请输入有效的 API 域名或通配符域名"));
    }
    let uid = id("dom");
    let version = if b["tls"] == "1.3" { "1.3" } else { "1.2" };
    let mut details = json!({"type":kind,"tls":version,"status":"pending","port":port("OPENSANDBOX_TLS_PORT",18443),
        "edition":b["edition"].as_str().unwrap_or("flash"),"createdBy":c.user.actor});
    if b.get("certificate").is_some() || b.get("privateKey").is_some() {
        let cert = certificate(&c.st, &uid, &name, &b, version)?;
        details = merge(details, cert);
    }
    let mut tx = c.st.db.begin().await?;
    quota::resource(&mut tx, &c.user.account, "domain", 0).await?;
    let obj = Store::add(&mut tx, &c.user, "domain", &uid, &name, details).await?;
    audit_tx(&mut tx, &c.user, "domain.bind", &uid, &name, &c.rid).await?;
    tx.commit().await?;
    Ok(public(obj))
}
fn certificate(st: &Store, uid: &str, name: &str, b: &V, version: &str) -> Result<V> {
    let chain = b["certificate"]
        .as_str()
        .filter(|s| s.len() < 65536)
        .ok_or_else(|| Fault::bad("需要 PEM 证书链"))?;
    let key = b["privateKey"]
        .as_str()
        .filter(|s| s.len() < 16384)
        .ok_or_else(|| Fault::bad("需要 PEM 私钥"))?;
    let (_, expires) = build(name, chain, key, tls_version(&json!(version)))
        .map_err(|_| Fault::bad("请检查证书有效期、SAN 域名以及私钥是否匹配"))?;
    Ok(
        json!({"_chain":chain,"_private":hex::encode(pools::seal(st,uid,key)?),"tls":version,
        "certExpires":expires,"certHash":digest(chain),"status":"ready"}),
    )
}
pub async fn replace(c: &Call, key: &str) -> Result<V> {
    let obj = c.st.item(&c.user.team, "domain", key).await?;
    let b = c.body()?;
    let patch = certificate(
        &c.st,
        obj["id"].as_str().unwrap(),
        obj["name"].as_str().unwrap(),
        &b,
        if b["tls"] == "1.3" { "1.3" } else { "1.2" },
    )?;
    let out = c.st.update(&c.user.team, "domain", key, patch).await?;
    c.st.audit(&c.user, "domain.certificate", key, "证书已轮换", &c.rid)
        .await?;
    Ok(public(out))
}
fn find(map: &Routes, host: &str) -> Option<Arc<Server>> {
    let items = map.read().ok()?;
    items.get(host).cloned().or_else(|| {
        items
            .get(&format!("*.{}", host.split_once('.')?.1))
            .cloned()
    })
}
async fn refresh(st: &Store, map: &Routes) -> Result<()> {
    let rows: Vec<V> = sqlx::query_scalar(
        "SELECT data FROM objects WHERE kind='domain' AND data->>'status'='ready'",
    )
    .fetch_all(&st.db)
    .await?;
    let mut next = HashMap::new();
    for row in rows {
        let uid = row["id"].as_str().unwrap();
        let name = row["name"].as_str().unwrap();
        let min = tls_version(&row["tls"]);
        let raw = hex::decode(row["_private"].as_str().unwrap_or("")).unwrap_or_default();
        if let Ok(key) = pools::open(st, uid, &raw)
            && let Ok((tls, _)) = build(name, row["_chain"].as_str().unwrap_or(""), &key, min)
        {
            let binding = Binding {
                id: uid.to_string(),
                cert_hash: row["certHash"].as_str().unwrap_or_default().into(),
                team: row["team"].as_str().unwrap().into(),
                kind: row["type"].as_str().unwrap().into(),
                host: name.into(),
            };
            next.insert(name.to_string(), Arc::new(Server { tls, binding, min }));
        }
    }
    *map.write().unwrap() = next;
    Ok(())
}
pub async fn listen(st: Store) -> anyhow::Result<()> {
    let socket = TcpListener::bind(("127.0.0.1", port("OPENSANDBOX_TLS_PORT", 18443))).await?;
    let map: Routes = Arc::default();
    let cb = map.clone();
    let mut acc = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    let negotiated = Ssl::new_ex_index::<Binding>()?;
    acc.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    acc.set_servername_callback(move |ssl, _| {
        let host = ssl
            .servername(NameType::HOST_NAME)
            .ok_or(SniError::ALERT_FATAL)?
            .to_ascii_lowercase();
        let srv = find(&cb, &host).ok_or(SniError::ALERT_FATAL)?;
        // OpenSSL 到达 SNI 回调时可能已经协商好协议版本。仅更新上下文的下限无法阻止本次降级。
        if srv.min == SslVersion::TLS1_3 && ssl.version2() != Some(SslVersion::TLS1_3) {
            return Err(SniError::ALERT_FATAL);
        }
        ssl.set_ssl_context(srv.tls.context())
            .map_err(|_| SniError::ALERT_FATAL)?;
        ssl.set_min_proto_version(Some(srv.min))
            .map_err(|_| SniError::ALERT_FATAL)?;
        // 固定握手时的绑定，防止 HTTP/2 连接被复用于刚换租户或刚轮换的域名。
        ssl.set_ex_data(negotiated, srv.binding.clone());
        Ok(())
    });
    let acceptor = acc.build();
    let db = st.clone();
    let routes = map.clone();
    tokio::spawn(async move {
        loop {
            if refresh(&db, &routes).await.is_err() {
                routes.write().unwrap().clear()
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    let max_connections = Arc::new(tokio::sync::Semaphore::new(128));
    tokio::spawn(async move {
        while let Ok((tcp, peer)) = socket.accept().await {
            let Ok(permit) = max_connections.clone().try_acquire_owned() else {
                continue;
            };
            let Ok(ssl) = Ssl::new(acceptor.context()) else {
                continue;
            };
            let Ok(mut stream) = tokio_openssl::SslStream::new(ssl, tcp) else {
                continue;
            };
            let st = st.clone();
            let map = map.clone();
            tokio::spawn(async move {
                let live = Arc::new(permit);
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(5), Pin::new(&mut stream).accept())
                        .await,
                    Ok(Ok(()))
                ) {
                    return;
                }
                let Some(host) = stream
                    .ssl()
                    .servername(NameType::HOST_NAME)
                    .map(str::to_ascii_lowercase)
                else {
                    return;
                };
                let h2 = stream.ssl().selected_alpn_protocol() == Some(b"h2");
                let Some(active) = stream.ssl().ex_data(negotiated).cloned() else {
                    return;
                };
                let svc = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let st = st.clone();
                        let host = host.clone();
                        let binding = find(&map, &host).filter(|s| s.binding == active);
                        let live = live.clone();
                        async move {
                            let mut req = req.map(Body::new);
                            let Some(srv) = binding else {
                                return Ok::<_, Infallible>(Fault::absent().into_response());
                            };
                            let authority = req.uri().authority().map(|v| v.host());
                            let supplied = req.headers().get("host");
                            let parsed = supplied
                                .and_then(|v| v.to_str().ok())
                                .and_then(|v| v.parse::<hyper::http::uri::Authority>().ok());
                            if (supplied.is_some() && parsed.is_none())
                                || (h2 && authority.is_none())
                                || (!h2 && parsed.is_none())
                                || authority.is_some_and(|v| !v.eq_ignore_ascii_case(&host))
                                || parsed.is_some_and(|v| !v.host().eq_ignore_ascii_case(&host))
                            {
                                return Ok(Fault::denied().into_response());
                            }
                            // HTTP/2 通常只发 :authority。完成 SNI 一致性检查后再供文件域名路由使用。
                            if h2 && supplied.is_none() {
                                let Some(value) = req.uri().authority()
                                    .and_then(|a| a.as_str().parse::<hyper::header::HeaderValue>().ok())
                                else {
                                    return Ok(Fault::denied().into_response());
                                };
                                req.headers_mut().insert(hyper::header::HOST, value);
                            }
                            req.extensions_mut().insert(live);
                            req.extensions_mut().insert(srv.binding.clone());
                            Ok(crate::gateway::handle(st, peer, req).await)
                        }
                    },
                );
                if h2 {
                    let _ = hyper::server::conn::http2::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .timer(hyper_util::rt::TokioTimer::new())
                    .max_concurrent_streams(32)
                    .max_header_list_size(32768)
                    .keep_alive_interval(Duration::from_secs(30))
                    .keep_alive_timeout(Duration::from_secs(10))
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
                    return;
                }
                let client = hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(10))
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), svc)
                    .with_upgrades();
                // 约束握手和首部阶段，长命令由已认证的执行期限与并发租约约束。
                let _ = client.await;
            });
        }
    });
    Ok(())
}
