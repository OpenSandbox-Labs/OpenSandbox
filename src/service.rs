//! 数据域协议代理。只有 Worker 可以打开 gVisor 端口，API 在交付每批数据时复验访问授权。
mod tunnel;
pub(crate) use tunnel::connect as connect_private;
use crate::{
    auth::{header, verify},
    domains::Binding,
    gateway::Call,
    model::*,
    observe,
    quota::Permit,
    store::Store,
};
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::{HeaderMap, Method, StatusCode, Version},
    response::Response,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Body as _, Frame},
    upgrade::OnUpgrade,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::{Value as V, json};
use std::{io, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{OwnedSemaphorePermit, mpsc},
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;
pub use tunnel::{Streams, accept};

const STREAM_LIMIT: u64 = 16 * MIB;
const IDLE: Duration = Duration::from_secs(60);
const WRITE: Duration = Duration::from_secs(10);
pub(crate) fn allowed(network: &V, port: u16) -> bool {
    port != 0
        && network["allowedPorts"]
            .as_array()
            .is_some_and(|a| a.contains(&json!(port)))
}

pub async fn authorize(
    st: &Store,
    team: &str,
    sid: &str,
    port: u16,
    token: &str,
    ip: IpAddr,
    read_only: bool,
) -> Result<User> {
    if token.starts_with(crate::port_grants::PREFIX) {
        if !read_only {
            return Err(Fault::denied());
        }
        let grant = crate::port_grants::resolve(st, token, ip).await?;
        if grant.sid != sid || grant.user.team != team || grant.port != port {
            return Err(Fault::absent());
        }
        return Ok(grant.user);
    }
    verify(st, team, sid, token, "traffic", ip).await
}
struct Access {
    call: Call,
    domain: Binding,
    port: u16,
    token: String,
    read_only: bool,
    generation: u64,
    route: String,
    // 101 后 Hyper 会交出连接，物理 TLS 连接的总名额仍要保留至 WebSocket 结束。
    _connection: Option<Arc<OwnedSemaphorePermit>>,
}
impl Access {
    async fn session(&self) -> Result<Session> {
        let c = &self.call;
        let s = c.st.get(&c.user.team, &c.sid).await?;
        c.user.check_preview(&s, self.port)?;
        if c.user.key_scope.is_some() && !self.read_only {
            return Err(Fault::denied());
        }
        if !allowed(&s.cfg.network, self.port) {
            return Err(Fault::new(403, "port_denied", "端口未授权"));
        }
        let bound:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM objects WHERE team=$1 AND kind='domain' AND id=$2 AND data->>'certHash'=$3 AND data->>'status'='ready')")
            .bind(&c.user.team).bind(&self.domain.id).bind(&self.domain.cert_hash).fetch_one(&c.st.db).await?;
        if !bound || s.cfg.trial {
            return Err(Fault::absent());
        }
        Ok(s)
    }
    async fn verify_token(&self) -> Result<()> {
        let c = &self.call;
        let user = authorize(
            &c.st,
            &c.user.team,
            &c.sid,
            self.port,
            &self.token,
            c.ip,
            self.read_only,
        )
        .await?;
        if user.actor != c.user.actor
            || user.team != c.user.team
            || user.grant != c.user.grant
            || user.epoch != c.user.epoch
        {
            return Err(Fault::denied());
        }
        Ok(())
    }
    async fn check(&self) -> Result<()> {
        self.verify_token().await?;
        let s = self.session().await?;
        if s.generation != self.generation
            || !matches!(s.state.as_str(), "running" | "resizing")
            || s.deadline <= now()
        {
            return Err(Fault::conflict("实例代次或租约已变化"));
        }
        Ok(())
    }
    async fn watch(&self, permit: &mut Permit) -> Fault {
        // 自动唤醒也会占用并发租约，从入口开始计时，避免长恢复后首轮续约过晚。
        let mut renewed = self.call.arrived;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if now() - self.call.arrived >= 600. {
                return deadline();
            }
            if let Err(e) = self.check().await {
                return e;
            }
            if now() - renewed >= 60. {
                if let Err(e) = permit.renew().await {
                    return e;
                }
                renewed = now();
            }
        }
    }
    async fn record(&self, status: u16, error: Option<&Fault>) {
        let c = &self.call;
        let (code, reason) = error.map_or((status, ""), |e| (e.code, e.reason.as_str()));
        if observe::record(
            c,
            &self.route,
            code,
            ((now() - c.arrived) * 1000.) as i32,
            reason,
            // 端口在连接结束时统一记账，此时可以直接写入最终结果。
            false,
        )
        .await
        .is_err()
        {
            tracing::warn!(rid = c.rid, "port telemetry failed");
        }
    }
}
fn upstream() -> Fault {
    Fault::new(502, "upstream", "沙箱内服务中断或协议错误")
}
fn deadline() -> Fault {
    Fault::new(504, "deadline", "端口请求或连接超时")
}
fn size() -> Fault {
    Fault::new(413, "size", "端口请求或响应超出限制")
}
fn canceled() -> Fault {
    Fault::new(499, "client_closed", "客户端已离开")
}

pub async fn proxy(
    st: &Store,
    b: &Binding,
    mut req: Request,
    rid: &str,
    ip: IpAddr,
) -> Result<Response> {
    let host = req.uri().authority().map(|a| a.host()).unwrap_or_else(|| {
        header(req.headers(), "host")
            .split(':')
            .next()
            .unwrap_or("")
    });
    let (port, sid) = host
        .split('.')
        .next()
        .and_then(|h| h.split_once('-'))
        .ok_or_else(Fault::absent)?;
    let port = port.parse::<u16>().map_err(|_| Fault::absent())?;
    if !b.host.starts_with("*.") || !safe_id(sid) || !sid.starts_with("rl-") || port == 0 {
        return Err(Fault::absent());
    }
    let websocket = req.headers().contains_key("upgrade");
    let mime = header(req.headers(), "content-type")
        .split(';')
        .next()
        .unwrap_or("");
    let grpc = mime == "application/grpc" || mime.starts_with("application/grpc+");
    let method = req.method().as_str();
    if !matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    ) || (grpc && (method != "POST" || req.version() != Version::HTTP_2))
    {
        return Err(Fault::new(405, "method", "端口不支持该请求方法或协议"));
    }
    let token = header(req.headers(), "e2b-traffic-access-token").to_string();
    let read_only = matches!(method, "GET" | "HEAD") && !websocket && !grpc;
    let user = authorize(st, &b.team, sid, port, &token, ip, read_only).await?;
    let call = Call {
        share: None,
        api_host: None,
        file_link: None,
        st: st.clone(),
        user,
        method: method.into(),
        path: "/ports".into(),
        raw: Bytes::new(),
        query: Default::default(),
        headers: Default::default(),
        rid: rid.into(),
        arrived: now(),
        ip,
        sid: sid.into(),
    };
    let kind = if grpc {
        "grpc"
    } else if websocket {
        "websocket"
    } else {
        "http"
    };
    let mut grant = Access {
        call,
        domain: b.clone(),
        port,
        token,
        read_only,
        generation: 0,
        route: format!("{method} /ports/{port}/{kind}"),
        _connection: req.extensions_mut().remove(),
    };
    let admitted = async {
        let session = grant.session().await?;
        let permit = Permit::take(st, &grant.call.user, &grant.call.sid, rid).await?;
        Ok((session, permit))
    }
    .await;
    let (session, mut permit) = match admitted {
        Ok(pair) => pair,
        Err(e) => {
            grant.record(0, Some(&e)).await;
            return Err(e);
        }
    };
    let opened = send(&mut grant, &session, req, websocket, grpc, &mut permit).await;
    let (mut remote, upgrade) = match opened {
        Ok(pair) => pair,
        Err(e) => {
            permit.release().await;
            grant.record(0, Some(&e)).await;
            return Err(e);
        }
    };
    let status = remote.status();
    let mut reply = Response::new(Body::empty());
    *reply.status_mut() = status;
    // 禁止 Set-Cookie、跳转、CORS 和认证头从不可信应用进入域名或控制面。
    copy_headers(
        remote.headers(),
        reply.headers_mut(),
        &[
            "content-type",
            "content-encoding",
            "content-language",
            "content-range",
            "etag",
            "last-modified",
            "accept-ranges",
            "mcp-session-id",
            "mcp-protocol-version",
            "grpc-status",
            "grpc-message",
            "grpc-encoding",
            "grpc-accept-encoding",
        ],
    );
    if grant.call.method == "HEAD" {
        copy_headers(remote.headers(), reply.headers_mut(), &["content-length"]);
    }
    if let Some(client) = upgrade {
        copy_headers(
            remote.headers(),
            reply.headers_mut(),
            &["sec-websocket-accept", "sec-websocket-protocol"],
        );
        reply
            .headers_mut()
            .insert("connection", "upgrade".parse().unwrap());
        reply
            .headers_mut()
            .insert("upgrade", "websocket".parse().unwrap());
        let app = hyper::upgrade::on(&mut remote);
        tokio::spawn(async move {
            let result = tokio::select! {
                value=ws(&grant,client,app)=>value,
                e=grant.watch(&mut permit)=>Err(e),
            };
            permit.release().await;
            grant.record(101, result.as_ref().err()).await;
        });
    } else if remote.body().is_end_stream() {
        // HEAD 和无正文响应不会由 Hyper 拉取 body，不能把它们计成调用者提前离开。
        permit.release().await;
        grant.record(status.as_u16(), None).await;
    } else {
        let (tx, rx) = mpsc::channel(1);
        *reply.body_mut() = Body::new(StreamBody::new(ReceiverStream::new(rx)));
        tokio::spawn(async move {
            let result = tokio::select! {
                _=tx.closed()=>Err(canceled()),
                value=stream(&grant,remote.into_body(),&tx,grpc)=>value,
                e=grant.watch(&mut permit)=>Err(e),
            };
            if result.is_err() {
                let _ = timeout(WRITE, tx.send(Err(io::Error::other("port stream stopped")))).await;
            }
            drop(tx);
            permit.release().await;
            grant.record(status.as_u16(), result.as_ref().err()).await;
        });
    }
    Ok(reply)
}

fn copy_headers(src: &HeaderMap, dst: &mut HeaderMap, names: &[&'static str]) {
    for &name in names {
        if let Some(value) = src.get(name) {
            dst.insert(name, value.clone());
        }
    }
}

// 旧快照中的 Guest 只有原来的有界 GET 预览。新协议和实际投递后的错误均不重试。
async fn legacy(a: &mut Access, path: &str) -> Result<Response> {
    a.generation = a.session().await?.generation;
    a.check().await?;
    let c = &a.call;
    let result = crate::worker::Job::new(
        &c.user.team,
        &c.sid,
        "call",
        json!({"op":"preview","port":a.port,"path":path,"_runningOnly":true}),
        &c.rid,
    )
    .route(&c.st)
    .await?;
    a.check().await?;
    let data = B64
        .decode(result["data"].as_str().ok_or_else(upstream)?)
        .map_err(|_| upstream())?;
    let mut reply = crate::gateway::bytes("application/octet-stream", data);
    if let Some(ty) = result["contentType"].as_str().and_then(|v| v.parse().ok()) {
        reply.headers_mut().insert("content-type", ty);
    }
    let code = result["status"]
        .as_u64()
        .filter(|v| (200..=599).contains(v))
        .ok_or_else(upstream)?;
    *reply.status_mut() = StatusCode::from_u16(code as u16).map_err(|_| upstream())?;
    Ok(reply)
}

async fn send(
    a: &mut Access,
    s: &Session,
    mut req: Request,
    ws: bool,
    grpc: bool,
    permit: &mut Permit,
) -> Result<(Response, Option<OnUpgrade>)> {
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", |v| v.as_str())
        .to_string();
    if !path.starts_with('/') || path.starts_with("//") || path.len() > 8192 {
        return Err(Fault::bad("端口路径无效"));
    }
    let mut upgrade = None;
    let mut out = Request::new(Body::empty());
    // 从空请求复制业务字段，避免把 API Key、流量令牌、Cookie 或内部 Worker 授权发给客体。
    copy_headers(
        req.headers(),
        out.headers_mut(),
        &[
            "accept",
            "accept-language",
            "content-type",
            "content-encoding",
            "range",
            "if-match",
            "if-none-match",
            "if-modified-since",
            "last-event-id",
            "mcp-protocol-version",
            "mcp-session-id",
            "grpc-timeout",
            "grpc-encoding",
            "grpc-accept-encoding",
        ],
    );
    let mut expected = String::new();
    if ws {
        let h = req.headers();
        let key = header(h, "sec-websocket-key");
        if req.method() != Method::GET
            || req.version() != Version::HTTP_11
            || !header(h, "upgrade").eq_ignore_ascii_case("websocket")
            || !header(h, "connection")
                .split(',')
                .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
            || header(h, "sec-websocket-version") != "13"
            || !B64.decode(key).is_ok_and(|v| v.len() == 16)
        {
            return Err(Fault::bad("无效的 WebSocket 握手"));
        }
        expected = B64.encode(openssl::sha::sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        copy_headers(
            h,
            out.headers_mut(),
            &[
                "sec-websocket-key",
                "sec-websocket-version",
                "sec-websocket-protocol",
            ],
        );
        out.headers_mut()
            .insert("connection", "upgrade".parse().unwrap());
        out.headers_mut()
            .insert("upgrade", "websocket".parse().unwrap());
        upgrade = Some(hyper::upgrade::on(&mut req));
    }
    let address = format!("127.0.0.1:{}", a.port);
    *out.method_mut() = req.method().clone();
    if grpc {
        *out.version_mut() = Version::HTTP_2;
        *out.uri_mut() = format!("http://{address}{path}")
            .parse()
            .map_err(|_| Fault::bad("gRPC 路径无效"))?;
        out.headers_mut().insert("te", "trailers".parse().unwrap());
    } else {
        *out.uri_mut() = path.parse().map_err(|_| Fault::bad("请求路径无效"))?;
        out.headers_mut().insert("host", address.parse().unwrap());
    }
    let data = timeout(
        Duration::from_secs(12),
        to_bytes(req.into_body(), MIB as usize),
    )
    .await
    .map_err(|_| deadline())?
    .map_err(|_| size())?;
    if !data.is_empty() && (a.read_only || ws) {
        return Err(Fault::bad("读取或升级请求不接受正文"));
    }
    *out.body_mut() = Body::from(data);
    // 读入正文可能花费数秒。即使调用者中途被撤权，也不能让请求触发自动唤醒。
    a.verify_token().await?;
    let (stream, generation) = match tunnel::connect(
        &a.call.st,
        s,
        a.port,
        &a.call.rid,
        a.call.user.key_scope.is_some() || a.token.starts_with(crate::port_grants::PREFIX),
    )
    .await
    {
        Err(e) if e.reason == "legacy_guest" && a.read_only && a.call.method == "GET" => {
            return Ok((legacy(a, &path).await?, None));
        }
        result => result?,
    };
    a.generation = generation;
    a.check().await?;
    let stream = TokioIo::new(stream);
    let offered = header(out.headers(), "sec-websocket-protocol").to_owned();
    let pending = timeout(Duration::from_secs(20), async {
        if grpc {
            let (mut sender, conn) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
                .max_header_list_size(32768)
                .handshake(stream)
                .await?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            sender.send_request(out).await
        } else {
            let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
                .max_buf_size(32768)
                .handshake(stream)
                .await?;
            tokio::spawn(async move {
                let _ = conn.with_upgrades().await;
            });
            sender.send_request(out).await
        }
    });
    // 等待响应头时也要响应撤权，不能让恶意上游一直占住并发名额。
    let remote = tokio::select! {
        e = a.watch(permit) => return Err(e),
        answer = pending => answer.map_err(|_|deadline())?.map_err(|_|upstream())?,
    };
    a.check().await?;
    if remote.status() == StatusCode::SWITCHING_PROTOCOLS {
        let chosen = header(remote.headers(), "sec-websocket-protocol");
        if !ws
            || !header(remote.headers(), "upgrade").eq_ignore_ascii_case("websocket")
            || header(remote.headers(), "sec-websocket-accept") != expected
            || !header(remote.headers(), "connection")
                .split(',')
                .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
            || (!chosen.is_empty() && !offered.split(',').any(|s| s.trim() == chosen))
        {
            return Err(upstream());
        }
    } else {
        upgrade = None;
    }
    if a.call.method != "HEAD"
        && header(remote.headers(), "content-length")
            .parse::<u64>()
            .is_ok_and(|n| n > STREAM_LIMIT)
    {
        return Err(size());
    }
    Ok((remote.map(Body::new), upgrade))
}

async fn stream(
    a: &Access,
    mut body: Body,
    tx: &mpsc::Sender<io::Result<Frame<Bytes>>>,
    grpc: bool,
) -> Result<()> {
    let mut sent = 0;
    while let Some(frame) = timeout(IDLE, body.frame()).await.map_err(|_| deadline())? {
        let Ok(frame) = frame else {
            // Worker 先断流时，优先记录已提交的端口撤销或实例变化，避免误判为客体异常。
            a.check().await?;
            return Err(upstream());
        };
        let frame = if let Some(data) = frame.data_ref() {
            sent += data.len() as u64;
            if sent > STREAM_LIMIT {
                return Err(size());
            }
            frame
        } else if let Some(h) = frame.trailers_ref().filter(|_| grpc) {
            // gRPC 的最终状态在 HTTP/2 trailers 中，不能将流中断误报为 RPC 成功。
            let mut trailers = HeaderMap::new();
            copy_headers(
                h,
                &mut trailers,
                &["grpc-status", "grpc-message", "grpc-status-details-bin"],
            );
            Frame::trailers(trailers)
        } else {
            continue;
        };
        a.check().await?;
        timeout(WRITE, tx.send(Ok(frame)))
            .await
            .map_err(|_| deadline())?
            .map_err(|_| canceled())?;
    }
    Ok(())
}

async fn ws(a: &Access, client: OnUpgrade, server: OnUpgrade) -> Result<()> {
    let (client, server) = timeout(WRITE, async { tokio::try_join!(client, server) })
        .await
        .map_err(|_| deadline())?
        .map_err(|_| upstream())?;
    let mut client = TokioIo::new(client);
    let mut server = TokioIo::new(server);
    let mut up = vec![0u8; 16384];
    let mut down = vec![0u8; 16384];
    let (mut rx, mut tx) = (0, 0);
    loop {
        tokio::select! {
            _=tokio::time::sleep(IDLE)=>return Err(deadline()),
            n=client.read(&mut up)=>{
                let n=n.map_err(|_|canceled())?;
                if n==0 {return Ok(());}
                rx+=n as u64;
                if rx>STREAM_LIMIT {return Err(size());}
                a.check().await?;
                timeout(WRITE,server.write_all(&up[..n])).await.map_err(|_|deadline())?.map_err(|_|upstream())?;
            },
            n=server.read(&mut down)=>{
                let Ok(n)=n else {a.check().await?;return Err(upstream());};
                if n==0 {return a.check().await;}
                tx+=n as u64;
                if tx>STREAM_LIMIT {return Err(size());}
                a.check().await?;
                timeout(WRITE,client.write_all(&down[..n])).await.map_err(|_|deadline())?.map_err(|_|canceled())?;
            }
        }
    }
}
