use crate::{
    admin,
    auth::{self, header},
    console, e2b,
    model::*,
    observe,
    quota::Permit,
    store::*,
    worker::{self, Job},
};
use axum::{
    Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::{Value as V, json};
use std::{collections::HashMap, net::SocketAddr, time::Duration};

pub struct Call {
    pub st: Store,
    pub user: User,
    pub method: String,
    pub path: String,
    pub raw: Bytes,
    pub query: HashMap<String, String>,
    pub headers: HeaderMap,
    pub rid: String,
    pub arrived: f64,
    pub ip: std::net::IpAddr,
    pub sid: String,
    pub share: Option<(String, u16)>,
    pub file_link: Option<crate::filetools::Grant>,
    pub api_host: Option<String>,
}
impl Call {
    pub fn q(&self, k: &str) -> &str {
        self.query.get(k).map_or("", String::as_str)
    }
    pub fn body(&self) -> Result<V> {
        if self.raw.is_empty() {
            return Ok(json!({}));
        }
        let obj: V = serde_json::from_slice(&self.raw)?;
        if !obj.is_object() {
            return Err(Fault::bad("请提交 JSON 对象"));
        }
        Ok(obj)
    }
    pub fn job(&self, sid: &str, op: &str, mut body: V) -> Job {
        if op == "call" && !self.user.allows(crate::key_scope::Action::Lifecycle) {
            body["_runningOnly"] = json!(true);
        }
        Job::new(&self.user.team, sid, op, body, &self.rid)
    }
    pub async fn guest(&self, body: V) -> Result<V> {
        self.job(&self.sid, "call", body).route(&self.st).await
    }
    pub fn idempotency(&self) -> Option<&str> {
        self.headers
            .get("idempotency-key")
            .and_then(|k| k.to_str().ok())
    }
    fn route(&self) -> String {
        // 只记录固定路由。客户提供的名称、路径、请求正文和令牌不得进入日志。
        let mut parts = vec![];
        for k in self.path.split('/').filter(|k| !k.is_empty()) {
            let safe = match k {
                "console"
                | "pop"
                | "admin"
                | "api"
                | "ops"
                | "v2"
                | "operations"
                | "capabilities"
                | "sandboxes"
                | "templates"
                | "snapshots"
                | "resources"
                | "connect"
                | "debug-key"
                | "execute"
                | "s3"
                | "import"
                | "list"
                | "grants"
                | "approvals"
                | "targets"
                | "rotate"
                | "files"
                | "WatchDir"
                | "file-links"
                | "file-uploads"
                | "artifacts"
                | "desktop"
                | "changes"
                | "find"
                | "replace"
                | "permissions"
                | "commit"
                | "contexts"
                | "health"
                | "pause"
                | "resume"
                | "timeout"
                | "fork"
                | "metrics"
                | "process.Process"
                | "filesystem.Filesystem"
                | "Start"
                | "List"
                | "ListDir"
                | "Stat"
                | "Move"
                | "Remove"
                | "MakeDir"
                | "SendSignal"
                | "CloseStdin"
                | "SendInput"
                | "Connect"
                | "restart"
                | "keys"
                | "volumes"
                | "quota"
                | "applications"
                | "events"
                | "usage"
                | "monitor"
                | "billing"
                | "budget"
                | "incidents"
                | "pools"
                | "ports"
                | "links"
                | "shared-preview"
                | "preview"
                | "browser"
                | "subtasks"
                | "volume-mounts"
                | "fc-volume-mounts"
                | "domains"
                | "accounts"
                | "teams"
                | "audit"
                | "requests"
                | "export"
                | "nodes"
                | "drain"
                | "tool"
                | "rules"
                | "dashboard"
                | "inspect"
                | "actions"
                | "ticket"
                | "build"
                | "images"
                | "me"
                | "password" => k,
                _ => ":id",
            };
            if parts.len() < 6 {
                parts.push(safe)
            }
        }
        // 扩展 HTTP 方法也来自客户端，不能把任意字符串写进诊断证据或链路。
        let method = match self.method.as_str() {
            m @ ("GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS") => m,
            _ => "OTHER",
        };
        format!("{method} /{}", parts.join("/"))
    }
}
pub fn ok(v: V) -> Response {
    Json(v).into_response()
}
pub fn created(v: V) -> Response {
    (StatusCode::CREATED, Json(v)).into_response()
}
pub fn empty() -> Response {
    StatusCode::NO_CONTENT.into_response()
}
pub fn bytes(kind: &'static str, data: impl Into<Body>) -> Response {
    let mut r = Response::new(data.into());
    r.headers_mut()
        .insert("content-type", HeaderValue::from_static(kind));
    r
}
fn secure(mut response: Response, rid: &str) -> Response {
    let h = response.headers_mut();
    const CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; frame-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'";
    // 仅允许页面连接签发分片地址时校验过的存储源，不放宽脚本和其他资源来源。
    let mut policy = HeaderValue::from_static(CSP);
    if h.get("content-type")
        .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
        && crate::artifact::enabled()
        && let Ok(url) = crate::artifact::upload_endpoint()
        && let Ok(value) = HeaderValue::from_str(&format!(
            "{CSP}; connect-src 'self' {}",
            url.origin().ascii_serialization()
        ))
    {
        policy = value;
    }
    h.insert("content-security-policy", policy);
    h.insert("x-request-id", HeaderValue::from_str(rid).unwrap());
    for (k, v) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    response
}

async fn dispatch(c: &Call) -> Result<Response> {
    let path = c.path.strip_prefix('/').ok_or_else(Fault::absent)?;
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["template-imports", sub @ ..] | ["console", "template-imports", sub @ ..] => {
            crate::builds::imports::api(c, sub).await.map(ok)
        }
        ["pop", "2026-08-20", "templates", sub @ ..] => {
            crate::template_api::dispatch(c, sub).await.map(ok)
        }
        ["pop", "2026-08-20", sub @ ..] => crate::team_api::dispatch(c, sub).await.map(ok),
        ["sandboxes", sid, "ports", port, "links", rest @ ..] if *sid == c.sid => {
            crate::port_grants::manage(c, port, rest).await
        }
        ["shared-preview"] if c.method == "GET" => crate::port_grants::preview(c).await,
        ["sandboxes", sid, "s3", sub @ ..] if *sid == c.sid => {
            crate::s3::dispatch(c, sub).await.map(ok)
        }
        ["console", "sandboxes", sid, "subtasks"] | ["sandboxes", sid, "subtasks"]
            if c.method == "POST" && *sid == c.sid =>
        {
            crate::subtasks::run(c, sid).await.map(ok)
        }
        ["console", "sandboxes", sid, "browser"] | ["sandboxes", sid, "browser"] => {
            Ok(ok(crate::browser::dispatch(c, sid).await?))
        }
        ["sandboxes", sid, "desktop"] | ["console", "sandboxes", sid, "desktop"] => {
            crate::desktop::dispatch(c, sid).await
        }
        ["admin", "api", sub @ ..] => admin::dispatch(c, sub).await,
        ["console", sub @ ..] => console::dispatch(c, sub).await,
        _ => e2b::dispatch(c, &parts).await,
    }
}
fn existing_task_control(c: &Call) -> bool {
    if c.sid.is_empty() {
        return false;
    }
    // 按规范化后的完整路径和动作分类，创建、连接读流、普通执行不能借用控制并发。
    let parts: Vec<_> = c.path.split('/').collect();
    match (c.method.as_str(), parts.as_slice()) {
        ("POST", ["", "sandboxes", _, "subtasks"] | ["", "console", "sandboxes", _, "subtasks"]) => {
            crate::subtasks::is_cancel(c)
        }
        ("DELETE", ["", "sandboxes", _])
        // SDK 不暴露流中的执行号，满载后仍需从列表读取目标再取消。
        | ("GET", ["", "contexts"])
        | ("POST", ["", "contexts", _, "cancel"])
        | ("POST", ["", "sandboxes", _, "pause" | "timeout"])
        | (
            "POST",
            [
                "",
                "process.Process",
                "SendSignal" | "SendInput" | "CloseStdin" | "Update",
            ],
        ) => true,
        ("POST", ["", "console", "sandboxes", _, "tool"]) => c
            .body()
            .is_ok_and(|b| matches!(b["type"].as_str(), Some("input" | "resize_pty" | "signal"))),
        _ => false,
    }
}
// MCP 先映射为相同的业务动作，再与原生 API 共用一次工作区、实例和并发检查。
pub async fn admit(c: &Call, gated: bool) -> Result<Option<Permit>> {
    let st = &c.st;
    let u = &c.user;
    crate::workspace::authorize(c).await?;
    if gated && existing_task_control(c) {
        Permit::control(st, u, &c.sid, &c.rid).await.map(Some)
    } else if gated {
        Permit::for_request(c).await.map(Some)
    } else {
        Ok(None)
    }
}
async fn request(c: Call) -> Response {
    if c.path == "/mcp" {
        return crate::mcp::dispatch(c).await;
    }
    let u = &c.user;
    let gated = !u.admin()
        && ((!c.path.starts_with("/console/") && !matches!(c.path.as_str(), "/ops" | "/metrics"))
            || c.path.starts_with("/console/sandboxes/")
            || (c.path.starts_with("/console/templates") && c.method != "GET"));
    let mut permit = admit(&c, gated).await;
    crate::trace::stage("admission", ((now() - c.arrived) * 1000.) as i32);
    let result = match &mut permit {
        // 不能在 202 应答时归还创建并发。许可随真实 Worker 任务一起释放。
        Ok(lease)
            if c.method == "POST" && c.path == "/sandboxes" && crate::launch::wants_async(&c) =>
        {
            crate::launch::submit(&c, lease.take()).await
        }
        Ok(_) => dispatch(&c).await,
        Err(e) => Err(e.clone()),
    };
    let reason = result
        .as_ref()
        .err()
        .map_or("", |e| e.reason.as_str())
        .to_owned();
    let mut reply = match result {
        Ok(r) => r,
        Err(e)
            if c.path.starts_with("/filesystem.Filesystem/")
                || c.path.starts_with("/process.Process/") =>
        {
            let code = match e.code {
                404 => "not_found",
                409 => "already_exists",
                403 => "permission_denied",
                413 | 429 => "resource_exhausted",
                400 => "invalid_argument",
                // 让 Connect 客户端区分排队或唤醒耗尽预算与内部执行错误。
                504 => "deadline_exceeded",
                _ => "internal",
            };
            (
                StatusCode::from_u16(e.code).unwrap(),
                Json(json!({"code":code,"message":e.message})),
            )
                .into_response()
        }
        Err(e) => e.into_response(),
    };
    let status = reply.status().as_u16();
    let took = ((now() - c.arrived) * 1000.) as i32;
    // 业务调用才计入租户请求曲线，后台自动刷新的列表不会放大调用量。
    if gated || status >= 400 || c.method != "GET" {
        use hyper::body::Body as _;
        let route = c.route();
        let stream = reply.extensions().get::<crate::trace::Process>().is_some();
        crate::trace::payload(c.raw.len(), reply.body().size_hint().exact());
        if let Err(e) = observe::record(&c, &route, status, took, &reason, stream).await {
            tracing::warn!(rid = c.rid, reason = e.reason, "request telemetry failed");
        }
    }
    if let Ok(Some(permit)) = permit {
        if reply
            .headers()
            .get("content-type")
            .is_some_and(|h| h == "application/connect+json" || h == crate::cells::NDJSON)
        {
            reply = guard_stream(&c, reply, permit)
        } else {
            permit.release().await;
        }
    }
    reply
}

fn guard_stream(c: &Call, reply: Response, mut permit: Permit) -> Response {
    let (parts, body) = reply.into_parts();
    let process = parts.extensions.get::<crate::trace::Process>().cloned();
    let rid = c.rid.clone();
    let arrived = c.arrived;
    let mut stream = body.into_data_stream();
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let st = c.st.clone();
    let ip = c.ip;
    let token = header(&c.headers, "x-access-token").to_owned();
    let team = c.user.team.clone();
    let sid = c.sid.clone();
    let code = c.path == "/execute";
    // 调试凭据可短至一秒，仅缩短受限连接的空闲检查间隔。
    let interval = Duration::from_secs(if c.user.key_scope.is_some() { 1 } else { 5 });
    // 长流不能沿用建立连接时的角色。空闲时定期收回失效连接，有输出时先重验再交付下一帧。
    tokio::spawn(async move {
        let mut last_renew = tokio::time::Instant::now();
        let mut output_bytes = 0_u64;
        let mut frames = None;
        let reader = loop {
            let frame = tokio::select! {
                _=tx.closed()=>break "reader_closed",
                msg=stream.next()=>match msg {Some(v)=>Some(v),None=>break "complete"},
                _=tokio::time::sleep(interval)=>None
            };
            if auth::verify(&st, &team, &sid, &token, "envd", ip)
                .await
                .is_err()
            {
                if code {
                    // 只发送固定错误，不再转发客体内容。直接 EOF 会被官方 SDK 当成成功。
                    let _=tx.try_send(Ok(Bytes::from_static(b"{\"type\":\"error\",\"name\":\"PermissionError\",\"value\":\"access revoked\",\"traceback\":\"\"}\n{\"type\":\"done\",\"status\":\"error\"}\n")));
                }
                break "revoked";
            }
            if last_renew.elapsed() >= Duration::from_secs(60) {
                if permit.renew().await.is_err() {
                    break "lease_lost";
                }
                last_renew = tokio::time::Instant::now();
            }
            // 限制积压，网络慢或已撤权的观察者都不能无限占用并发。
            if let Some(v) = frame {
                let count = v.as_ref().map_or(0, Bytes::len) as u64;
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(10), tx.send(v)).await,
                    Ok(Ok(()))
                ) {
                    break "reader_closed";
                }
                output_bytes += count;
                // 记录网关交给 HTTP 响应通道的时刻。客户端断开时不虚构已经送达的末帧。
                let ms = ((now() - arrived) * 1000.) as i32;
                frames.get_or_insert((ms, ms)).1 = ms;
            }
        };
        permit.release().await;
        if let Some(receipt) = process {
            crate::trace::finish(&st, &rid, &receipt, reader, arrived, output_bytes, frames).await;
        }
    });
    Response::from_parts(
        parts,
        Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)),
    )
}

fn canonical(raw: &str) -> Result<&str> {
    if !raw.starts_with('/') || raw.contains("//") {
        return Err(Fault::absent());
    }
    match raw.strip_prefix("/v2/") {
        Some(rest)
            if matches!(
                rest.split('/').next(),
                Some("sandboxes" | "snapshots" | "templates" | "operations" | "capabilities")
            ) =>
        {
            Ok(&raw[3..])
        }
        Some(_) => Err(Fault::absent()),
        None => Ok(raw),
    }
}

async fn route(st: Store, peer: SocketAddr, req: Request, rid: &str, span: V) -> Result<Response> {
    let arrived = now();
    if let Some(b) = req
        .extensions()
        .get::<crate::domains::Binding>()
        .filter(|b| {
            b.kind == "data"
                && !(req.uri().path() == "/files"
                    && url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
                        .any(|(k, _)| k == "signature"))
        })
        .cloned()
    {
        // 数据域只交给授权端口代理，不能按路径进入控制面或解释器。
        return crate::service::proxy(&st, &b, req, rid, peer.ip()).await;
    }
    let (parts, body) = req.into_parts();
    let method = parts.method.as_str();
    let raw_path = parts.uri.path();
    let h = parts.headers;
    let binding = parts.extensions.get::<crate::domains::Binding>();
    let mut query = HashMap::new();
    for (k, v) in
        url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned()
    {
        if query.insert(k, v).is_some() && raw_path == "/files" {
            return Err(Fault::bad("文件参数不得重复"));
        }
    }
    let signed = raw_path == "/files" && query.contains_key("signature");
    // 鉴权、审计和实际分发共享同一条路由。版本前缀仅属于公开的 E2B 控制面。
    let path = canonical(raw_path)?;
    // SDK 文件传输使用 username，Connect RPC 使用 Basic user:，均只允许沙箱普通用户。
    if (path == "/files"
        || path.starts_with("/filesystem.Filesystem/")
        || path.starts_with("/process.Process/"))
        && (query
            .get("username")
            .is_some_and(|u| !matches!(u.as_str(), "" | "user"))
            || h.get_all("authorization")
                .iter()
                .any(|v| v.as_bytes() != b"Basic dXNlcjo="))
    {
        return Err(Fault::denied());
    }
    if binding.is_some()
        && !matches!(
            path.split('/').nth(1),
            Some(
                "sandboxes"
                    | "operations"
                    | "capabilities"
                    | "mcp"
                    | "templates"
                    | "snapshots"
                    | "files"
                    | "health"
                    | "contexts"
                    | "execute"
                    | "filesystem.Filesystem"
                    | "process.Process"
            )
        )
    {
        return Err(Fault::absent());
    }
    if path == "/mcp"
        && let Some(response) = crate::mcp::transport(method, &h, binding.map(|b| b.host.as_str()))
    {
        return Ok(response);
    }
    if method == "GET" {
        if path == "/healthz" {
            return Ok(ok(json!({"status":"ok"})));
        }
        if matches!(path, "/readyz" | "/controlz") {
            let ping: String = redis::cmd("PING")
                .query_async(&mut st.redis.clone())
                .await?;
            // PG 重启会释放全部节点租约。未重新注册前，旧心跳仍可能落在 15 秒窗口内。
            let online: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM nodes WHERE heartbeat>$1 AND heartbeat>=extract(epoch FROM pg_postmaster_start_time())",
            )
            .bind(now() - 15.)
            .fetch_one(&st.db)
            .await?;
            // 控制面允许先启动，执行就绪仍要求至少一台在线节点。
            if ping != "PONG" || (path == "/readyz" && online == 0) {
                return Err(Fault::busy());
            }
            return Ok(ok(
                json!({"status":"ready","instance":st.instance,"workers":online,"postgres":"up","redis":"up"}),
            ));
        }
        let asset = match path {
            // 旧书签的片段只在浏览器可见，由同源脚本按白名单转换。
            "/help" | "/help/en" | "/help/zh" | "/help/zh-CN" | "/help.html" | "/help.en.html"
            | "/manual" | "/manual/en" | "/manual/zh" | "/manual/zh-CN" | "/manual.html"
            | "/manual.en.html" => Some(("docs-redirect.html", "text/html; charset=utf-8")),
            "/assets/locale.js" => Some(("locale.js", "text/javascript; charset=utf-8")),
            "/assets/console.en.js" => Some(("console.en.js", "text/javascript; charset=utf-8")),
            "/assets/docs-redirect.js" => {
                Some(("docs-redirect.js", "text/javascript; charset=utf-8"))
            }
            "/assets/console.js" => Some(("console.js", "text/javascript; charset=utf-8")),
            "/assets/console.css" => Some(("console.css", "text/css; charset=utf-8")),
            "/assets/opensandbox.svg" | "/favicon.ico" => {
                Some(("opensandbox.svg", "image/svg+xml"))
            }
            "/" | "/admin" | "/share" => Some(("index.html", "text/html; charset=utf-8")),
            p if p.starts_with("/sandbox/")
                || (p.starts_with("/admin/") && !p.starts_with("/admin/api/")) =>
            {
                Some(("index.html", "text/html; charset=utf-8"))
            }
            _ => None,
        };
        if let Some((name, kind)) = asset {
            return Ok(bytes(
                kind,
                tokio::fs::read(home().join("web").join(name)).await?,
            ));
        }
    }
    if !matches!(method, "GET" | "POST" | "PATCH" | "DELETE" | "PUT") {
        return Err(Fault::bad("请求方法不支持"));
    }
    // 只有单文件上传实现了解压后的大小限制，其他路由继续拒绝压缩请求。
    let encoding = header(&h, "content-encoding");
    if !matches!(encoding, "" | "identity")
        && !(method == "POST" && path == "/files" && encoding == "gzip")
    {
        return Err(Fault::bad("不支持压缩请求体"));
    }
    // 只给已鉴权的镜像上传放宽正文限制，普通接口仍使用原来的 1 MiB 上限。
    let upload = method == "POST"
        && matches!(
            path,
            "/template-imports/upload" | "/console/template-imports/upload"
        );
    let _slot = if upload {
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let u = auth::authenticate(&st, &h, peer.ip(), path).await?;
        crate::builds::imports::authorize(&u)?;
        if header(&h, "content-type") != "application/octet-stream" {
            return Err(Fault::bad("仅支持 Docker save 归档"));
        }
        Some(SLOTS.try_acquire().map_err(|_| Fault::busy())?)
    } else {
        None
    };
    let (seconds, limit) = if upload {
        (300, 256 * MIB as usize)
    } else {
        (12, MAX_BODY)
    };
    let raw = tokio::time::timeout(Duration::from_secs(seconds), to_bytes(body, limit))
        .await
        .map_err(|_| Fault::new(408, "deadline", "读取请求超时"))?
        .map_err(|_| Fault::new(413, "size", "请求内容过大"))?;
    if method == "POST" && path == "/internal/node-lease" {
        return Ok(ok(crate::node_identity::accept(
            &st,
            header(&h, "x-opensandbox-signature"),
            &raw,
        )
        .await?));
    }
    let login = match (method, path) {
        ("POST", "/ops/tickets") => Some("ticket"),
        ("POST", "/admin/tickets") => Some("admin"),
        ("POST", "/ops/login") => Some("redeem"),
        ("DELETE", "/ops/login") => Some("logout"),
        ("POST", "/console/login/code") => Some("send_code"),
        ("POST", "/console/login") => Some("verify_code"),
        _ => None,
    };
    if let Some(op) = login {
        let obj = if raw.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&raw)?
        };
        let v = auth::login(&st, &h, op, &obj, peer.ip(), rid).await?;
        return Ok(if op == "logout" { empty() } else { ok(v) });
    }
    if path == "/internal/alerts" && method == "POST" {
        if !equal(
            header(&h, "authorization"),
            &format!("Bearer {}", secret("alerts.key")?),
        ) {
            return Err(Fault::denied());
        }
        observe::webhook(&st, serde_json::from_slice(&raw)?).await?;
        return Ok(empty());
    }
    // 签名链接仅进入 /files。未知、过期或撤销的签名不能回退为其他请求头授权。
    // 分享入口只信任专属票据，浏览器已有的完整登录态和任何客户端传入的实例 ID 都不能替代它。
    let visit = if path == "/shared-preview" {
        if method != "GET"
            || !raw.is_empty()
            || query.keys().any(|k| k != "path")
            || h.get_all("x-opensandbox-share").iter().count() != 1
        {
            return Err(Fault::absent());
        }
        Some(crate::port_grants::resolve(&st, header(&h, "x-opensandbox-share"), peer.ip()).await?)
    } else {
        None
    };
    let (user, file_link) = if let Some(v) = &visit {
        (v.user.clone(), None)
    } else if signed
        && let Some(u) = crate::filetools::direct_sdk(&st, method, &query, &h, peer.ip()).await?
    {
        let claimed = header(&h, "e2b-sandbox-id");
        if binding.is_some_and(|b| b.kind == "data")
            && header(&h, "host").split('.').next() != Some(&format!("49983-{claimed}"))
        {
            return Err(Fault::absent());
        }
        (u, None)
    } else if signed {
        let (u, grant) = crate::filetools::resolve(&st, method, &query, peer.ip()).await?;
        let claimed = header(&h, "e2b-sandbox-id");
        if (!claimed.is_empty() && claimed != grant.sid)
            || (binding.is_some_and(|b| b.kind == "data")
                && header(&h, "host").split('.').next() != Some(&format!("49983-{}", grant.sid)))
        {
            return Err(Fault::absent());
        }
        (u, Some(grant))
    } else {
        (auth::authenticate(&st, &h, peer.ip(), path).await?, None)
    };
    if binding.is_some_and(|b| b.team != user.team) {
        return Err(Fault::absent());
    }
    let sid = if let Some(v) = &visit {
        &v.sid
    } else if let Some(g) = &file_link {
        &g.sid
    } else if user.role == "guest" {
        header(&h, "e2b-sandbox-id")
    } else {
        path.split('/')
            .find(|v| v.starts_with("rl-") && safe_id(v))
            .unwrap_or("")
    }
    .to_string();
    let call = Call {
        share: visit.map(|v| (v.id, v.port)),
        file_link,
        api_host: binding
            .filter(|b| b.kind == "control")
            .map(|b| b.host.clone()),
        st,
        user,
        method: method.to_owned(),
        path: path.into(),
        raw,
        query,
        headers: h,
        rid: rid.into(),
        arrived,
        ip: peer.ip(),
        sid,
    };
    tokio::spawn(crate::trace::scope(span, request(call)))
        .await
        .map_err(|_| Fault::worker("请求处理异常"))
}
async fn gateway(
    State(st): State<Store>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    handle(st, peer, req).await
}
pub async fn handle(st: Store, peer: SocketAddr, req: Request) -> Response {
    let rid = random(12);
    let span = crate::trace::begin(req.headers());
    let traceparent = crate::trace::header(&span);
    let mut res = route(st, peer, req, &rid, span)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    res.headers_mut().insert("traceparent", traceparent);
    secure(res, &rid)
}
pub async fn serve() -> anyhow::Result<()> {
    use axum::serve::ListenerExt;
    crate::worker::validate_routes()?;
    let address: std::net::IpAddr = env_or("OPENSANDBOX_API_BIND", "127.0.0.1").parse()?;
    let st = Store::connect(false).await?;
    // Connect 的 PID、输出和退出状态是分开的短帧。不能让后一帧等待上一帧的延迟 ACK。
    let listener = tokio::net::TcpListener::bind((address, api_port()))
        .await?
        .tap_io(|socket| {
            if let Err(error) = socket.set_nodelay(true) {
                tracing::warn!(%error, "cannot enable TCP_NODELAY");
            }
        });
    tokio::spawn(crate::oncall::run(st.clone()));
    tokio::spawn(crate::scheduler::reconcile(st.clone()));
    crate::otlp::start(st.clone());
    if !stateless_api() {
        tokio::fs::create_dir_all(run_root()).await?;
        tokio::fs::write(
            run_root().join(format!("api-{}.instance", api_port())),
            &st.instance,
        )
        .await?;
    }
    if port("OPENSANDBOX_TLS_PORT", 18443) != 0 {
        crate::domains::listen(st.clone()).await?;
    }
    let router = Router::new().fallback(gateway).with_state(st);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(worker::shutdown())
    .await?;
    Ok(())
}
