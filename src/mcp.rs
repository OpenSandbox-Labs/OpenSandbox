//! 无状态 MCP。每条消息独立鉴权，进程与日志由现有 Guest 持有，断开读者不会杀掉任务。
use crate::{
    auth::{self, header},
    catalog, e2b,
    gateway::{Call, admit, ok},
    model::*,
    observe, store,
};
use axum::{
    body::to_bytes,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value as V, json};
use std::time::Duration;

mod stdio;
mod tools;
pub use stdio::stdio;
pub use tools::scopes;
use tools::{TOOLS, Tool, tools};
const VERSION: &str = "2025-11-25";

pub fn transport(method: &str, h: &HeaderMap, tls_host: Option<&str>) -> Option<Response> {
    // Host 由请求方指定，不能拿它作为可信 Origin。只允许真实监听地址或已校验 SNI 的精确 API 域名。
    if h.contains_key("origin") {
        let origin = header(h, "origin");
        let allowed = match tls_host {
            Some(host) => {
                let port = store::port(
                    "OPENSANDBOX_TLS_PUBLIC_PORT",
                    store::port("OPENSANDBOX_TLS_PORT", 18443),
                );
                let suffix = if port == 443 {
                    String::new()
                } else {
                    format!(":{port}")
                };
                origin == format!("https://{host}{suffix}")
            }
            None => {
                origin == store::url(store::api_port())
                    || origin == format!("http://localhost:{}", store::api_port())
            }
        };
        if !allowed || h.get_all("origin").iter().count() != 1 {
            return Some(StatusCode::FORBIDDEN.into_response());
        }
    }
    if method != "POST" {
        return Some((StatusCode::METHOD_NOT_ALLOWED, [("allow", "POST")]).into_response());
    }
    if h.get_all("mcp-protocol-version")
        .iter()
        .any(|v| v != VERSION)
        || ["x-api-key", "x-opensandbox-session", "authorization"]
            .iter()
            .map(|k| h.get_all(*k).iter().count())
            .sum::<usize>()
            > 1
    {
        return Some(StatusCode::BAD_REQUEST.into_response());
    }
    let mime = |s: &str, kind: &str| {
        s.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case(kind)
    };
    if !mime(header(h, "content-type"), "application/json") {
        return Some(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
    }
    let accepts = |kind| {
        h.get_all("accept")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(','))
            .any(|s| mime(s, kind))
    };
    if !accepts("application/json") || !accepts("text/event-stream") {
        return Some(StatusCode::NOT_ACCEPTABLE.into_response());
    }
    None
}

fn error(id: &V, code: i32, message: &str) -> V {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn invalid(code: i32, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(error(&V::Null, code, message)),
    )
        .into_response()
}

pub async fn dispatch(mut c: Call) -> Response {
    let Ok(msg) = serde_json::from_slice::<V>(&c.raw) else {
        return invalid(-32700, "JSON 格式错误");
    };
    let id = &msg["id"];
    if msg["jsonrpc"] != "2.0"
        || msg.get("id").is_some() && !(id.is_string() || id.is_i64() || id.is_u64())
    {
        return invalid(-32600, "无效的 JSON-RPC 请求");
    }
    let Some(method) = msg["method"].as_str() else {
        if !id.is_null()
            && msg.get("method").is_none()
            && (msg["result"].is_object() ^ msg["error"].is_object())
        {
            return StatusCode::ACCEPTED.into_response();
        }
        return invalid(-32600, "缺少方法");
    };
    let p = &msg["params"];
    if id.is_null() {
        // 通知没有请求 ID，绝不把缺失 ID 的 tools/call 当成可执行请求。
        return if method.starts_with("notifications/")
            && (msg.get("params").is_none() || p.is_object())
        {
            StatusCode::ACCEPTED.into_response()
        } else {
            invalid(-32600, "仅接受 MCP 通知")
        };
    }
    let invalid_params = || ok(error(id, -32602, "无效的方法参数"));
    if msg.get("params").is_some() && !p.is_object() {
        return invalid_params();
    }
    let result = match method {
        "initialize" => {
            if !p["protocolVersion"].is_string()
                || !p["capabilities"].is_object()
                || !p["clientInfo"]["name"].is_string()
                || !p["clientInfo"]["version"].is_string()
            {
                return invalid_params();
            }
            json!({"protocolVersion":VERSION,"capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":"opensandbox","version":env!("CARGO_PKG_VERSION")},
                "instructions":"工具使用当前工作区。后台任务使用 sandboxID 和 pid 续读，不自动重试执行。"})
        }
        "ping" => json!({}),
        "tools/list" if p.get("cursor").is_some() => return invalid_params(),
        "tools/list" => tools(&c.user, ""),
        "tools/call" => {
            let Some(t) = TOOLS.iter().find(|t| p["name"] == t.name) else {
                return ok(error(id, -32602, "工具不存在"));
            };
            if p.get("task").is_some() || p.get("arguments").is_some_and(|a| !a.is_object()) {
                return invalid_params();
            }
            let mut args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let output = invoke(&mut c, t, &mut args).await;
            report(&c, t, &args, output).await
        }
        _ => return ok(error(id, -32601, "未知的 MCP 方法")),
    };
    ok(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

// 业务参数不能指定路由、Team 或 Worker 动作。归一为既有操作后再取额度，控制请求单独计数。
fn route(c: &mut Call, tool: &str, b: &V) {
    c.sid = b["sandboxID"].as_str().unwrap_or("").into();
    let sid = &c.sid;
    let (method, path) = match tool {
        "sandbox_list" | "tools_search" => ("GET", "/console/sandboxes".into()),
        "sandbox_status" => ("GET", format!("/console/sandboxes/{sid}")),
        "sandbox_create" => ("POST", "/sandboxes".into()),
        "sandbox_pause" => ("POST", format!("/sandboxes/{sid}/pause")),
        "sandbox_connect" => ("POST", format!("/sandboxes/{sid}/connect")),
        "sandbox_renew" => ("POST", format!("/sandboxes/{sid}/timeout")),
        "sandbox_resize" => ("PATCH", format!("/sandboxes/{sid}/resources")),
        "sandbox_delete" => ("DELETE", format!("/sandboxes/{sid}")),
        "snapshot_create" => ("POST", format!("/sandboxes/{sid}/snapshots")),
        "snapshot_list" => ("GET", "/console/snapshots".into()),
        "snapshot_delete" => ("DELETE", "/snapshots/id".into()),
        "command_list" | "command_wait" | "command_logs" => {
            ("GET", format!("/sandboxes/{sid}/commands"))
        }
        _ => {
            let kind = match tool {
                "command_cancel" => "signal",
                "command_input" => "input",
                "command_run" => "background",
                "code_run" => b["language"].as_str().unwrap_or_default(),
                "endpoint_get" => "preview",
                _ => "files",
            };
            c.raw = json!({"type":kind}).to_string().into();
            ("POST", format!("/console/sandboxes/{sid}/tool"))
        }
    };
    c.method = method.into();
    c.path = path;
    c.query.clear();
    for k in ["limit", "nextToken"] {
        if let Some(v) = b.get(k) {
            c.query.insert(
                k.into(),
                v.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string()),
            );
        }
    }
}

async fn invoke(c: &mut Call, t: &Tool, b: &mut V) -> Result<V> {
    if !t.allowed(&c.user) {
        return Err(Fault::denied());
    }
    t.validate(b)?;
    route(c, t.name, b);
    let permit = admit(c, true).await?;
    let result = execute(c, t.name, b).await;
    if let Some(p) = permit {
        p.release().await;
    }
    // 长等待期间可能发生密钥禁用、收窄或成员降级，交付数据前重新按原入口验证。
    if result.is_ok() && !c.sid.is_empty() {
        let current = auth::authenticate(&c.st, &c.headers, c.ip, "/mcp").await?;
        if current.team != c.user.team
            || current.epoch != c.user.epoch
            || current.grant != c.user.grant
            || !t.allowed(&current)
        {
            return Err(Fault::denied());
        }
    }
    result
}

fn pick(v: &V, fields: &[&str]) -> V {
    fields
        .iter()
        .filter_map(|k| v.get(*k).map(|v| (*k, v.clone())))
        .collect()
}

fn summary(v: &V) -> V {
    // 只返回实例引用、状态和资源信息，避免元数据、变量、挂载配置或 E2B 访问凭证进入模型上下文。
    pick(
        v,
        &[
            "sandboxID",
            "templateID",
            "state",
            "visibility",
            "generation",
            "revision",
            "timeout",
            "deadline",
            "expiresAt",
            "idleSeconds",
            "lightSleepAfterSeconds",
            "sleepMode",
            "cpuCount",
            "memoryMB",
            "diskSizeMB",
            "actual",
            "populated",
            "snapshotBytes",
            "inflight",
        ],
    )
}
fn snapshot(v: &V) -> V {
    let mut r = pick(v, &["name", "source", "status", "size", "expiresAt"]);
    r["snapshotID"] = v["id"].clone();
    r
}
async fn list(c: &Call, kind: &str) -> Result<V> {
    let r = e2b::dispatch(c, &[kind]).await?;
    let next = header(r.headers(), "x-next-token").to_owned();
    let data = to_bytes(r.into_body(), 16 * MIB as usize)
        .await
        .map_err(|_| Fault::busy())?;
    let rows: Vec<V> = serde_json::from_slice(&data)?;
    let items: Vec<_> = rows
        .iter()
        .map(if kind == "sandboxes" {
            summary
        } else {
            snapshot
        })
        .collect();
    Ok(json!({(kind):items,"nextToken":(!next.is_empty()).then_some(next)}))
}

async fn execute(c: &Call, tool: &str, b: &mut V) -> Result<V> {
    let (sid, st, u) = (&c.sid, &c.st, &c.user);
    match tool {
        "tools_search" => Ok(tools(u, b["query"].as_str().unwrap_or_default())),
        "sandbox_list" => list(c, "sandboxes").await,
        "snapshot_list" => list(c, "snapshots").await,
        "sandbox_status" => Ok(summary(&st.get(&u.team, sid).await?.detail(false))),
        "sandbox_create" => {
            let args = b.as_object_mut().unwrap();
            let key = args.remove("idempotencyKey").unwrap();
            if let Some(ports) = args.remove("allowedPorts") {
                args.insert("network".into(), json!({"allowedPorts":ports}));
            }
            Ok(summary(
                &catalog::create(st, u, b, key.as_str(), &c.rid).await?,
            ))
        }
        "sandbox_pause" | "sandbox_delete" | "sandbox_resize" | "sandbox_connect"
        | "sandbox_renew" => {
            let op = match tool {
                "sandbox_pause" => "pause",
                "sandbox_delete" => "delete",
                "sandbox_resize" => "resize",
                "sandbox_connect" => "connect",
                _ => "renew",
            };
            Ok(summary(&c.job(sid, op, b.clone()).route(st).await?))
        }
        "snapshot_create" => Ok(snapshot(
            &c.job(sid, "snapshot", b.clone()).route(st).await?,
        )),
        "snapshot_delete" => {
            let key = b["snapshotID"].as_str().unwrap();
            let obj = st.item(&u.team, "snapshot", key).await?;
            if obj["id"] != key {
                return Err(Fault::absent());
            }
            u.check_env(&serde_json::from_value(obj["_cfg"].clone())?)?;
            e2b::delete_snapshot(c, &obj).await?;
            Ok(json!({"snapshotID":key,"deleted":true}))
        }
        "file_write" => {
            let data = b["content"].as_str().unwrap();
            if data.len() > MIB as usize {
                return Err(Fault::new(413, "size", "单文件上限为 1 MiB"));
            }
            c.guest(json!({"op":"write","path":b["path"],"data":B64.encode(data)}))
                .await
        }
        "file_read" => {
            let v = c.guest(json!({"op":"read","path":b["path"]})).await?;
            page(&v, b)
        }
        "file_list" => {
            c.guest(json!({"op":"ListDir","path":b["path"],"depth":1}))
                .await
        }
        "file_delete" => c.guest(json!({"op":"Remove","path":b["path"]})).await,
        "endpoint_get" => {
            let path = b["path"].as_str().unwrap_or("/");
            let v = c
                .guest(json!({"op":"preview","port":b["port"],"path":path,"seconds":5}))
                .await?;
            // 每次 GET 都会重新访问应用，不能跨两次 GET 拼接可能已变化的响应。
            let mut out = page(&v, b)?;
            out["status"] = v["status"].clone();
            out["contentType"] = v["contentType"].clone();
            out["truncated"] = json!(!out["nextOffset"].is_null());
            out.as_object_mut().unwrap().remove("nextOffset");
            Ok(out)
        }
        "code_run" => {
            let mut job = e2b::cell(b)?;
            job["_deadline"] = json!(c.arrived + job["seconds"].as_f64().unwrap());
            let r = c.guest(job).await?;
            Ok(json!({"events":r["events"]}))
        }
        "command_run" => {
            let seconds =
                b["seconds"]
                    .as_f64()
                    .unwrap_or(if b["background"] == true { 0. } else { 15. });
            // 两种输入都走 command_run 的权限、配额与进程注册。参数数组不做字符串拼接，也不经过 Shell。
            let process = if let Some(argv) = b["argv"].as_array() {
                json!({"cmd":argv[0],"args":&argv[1..],"cwd":b["cwd"]})
            } else {
                json!({"cmd":"/bin/bash","args":["-c",b["command"]],"cwd":b["cwd"]})
            };
            let mut job = e2b::command(&process, b["stdin"] == true, seconds)?;
            if seconds > 0. {
                job["_deadline"] = json!(c.arrived + seconds);
                job["limitExecution"] = json!(true);
            }
            // 启动仅投递一次。同步调用也走同一 PID，观察截止后调用方可选择继续等待或取消。
            let result = c.guest(job).await?;
            b["pid"] = result["pid"].clone();
            if b["background"] == true {
                return Ok(json!({"pid":b["pid"],"started":true}));
            }
            read_command(c, b, Some(15)).await
        }
        "command_list" => {
            let items = processes(c).await?;
            let rows: Vec<_> = items
                .iter()
                .map(|r| {
                    pick(
                        r,
                        &[
                            "pid",
                            "running",
                            "exitCode",
                            "stdoutBytes",
                            "stdoutStart",
                            "stderrBytes",
                            "truncated",
                            "pty",
                        ],
                    )
                })
                .collect();
            Ok(json!({"processes":rows}))
        }
        "command_logs" => read_command(c, b, None).await,
        "command_wait" => read_command(c, b, Some(b["waitSeconds"].as_u64().unwrap_or(15))).await,
        "command_input" => {
            c.guest(json!({"op":"input","pid":b["pid"],"close":b["close"]==true,
            "data":B64.encode(b["content"].as_str().unwrap())}))
                .await
        }
        "command_cancel" => {
            c.guest(json!({"op":"signal","pid":b["pid"],"signal":9}))
                .await?;
            Ok(json!({"pid":b["pid"],"cancelRequested":true}))
        }
        _ => Err(Fault::bad("工具未实现")),
    }
}

fn decode(v: &V) -> Result<Vec<u8>> {
    B64.decode(v.as_str().ok_or_else(Fault::busy)?)
        .map_err(|_| Fault::worker("返回的字节数据无效"))
}
fn text_or_bytes(out: &mut V, key: &str, data: &[u8]) {
    if let Ok(text) = std::str::from_utf8(data) {
        out[key] = json!(text);
    } else {
        out[format!("{key}Base64")] = json!(B64.encode(data));
    }
}
fn page(v: &V, b: &V) -> Result<V> {
    let data = decode(&v["data"])?;
    let offset = b["offset"].as_u64().unwrap_or_default() as usize;
    if offset > data.len() {
        return Err(Fault::bad("文件偏移超过末尾"));
    }
    let mut end = (offset + 65536).min(data.len());
    if let Ok(text) = std::str::from_utf8(&data) {
        end = text.floor_char_boundary(end);
    }
    let mut out = json!({"size":data.len(),"nextOffset":(end<data.len()).then_some(end)});
    text_or_bytes(&mut out, "content", &data[offset..end]);
    Ok(out)
}

async fn processes(c: &Call) -> Result<Vec<V>> {
    let mut v = c
        .job(&c.sid, "observe", json!({"op":"processes"}))
        .route(&c.st)
        .await?;
    Ok(serde_json::from_value(v["processes"].take())?)
}
async fn read_command(c: &Call, b: &V, wait: Option<u64>) -> Result<V> {
    let mut active = None;
    if let Some(seconds) = wait {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            let rows = processes(c).await?;
            let row = rows
                .iter()
                .find(|r| r["pid"] == b["pid"])
                .ok_or_else(Fault::absent)?;
            if row["running"] != true || tokio::time::Instant::now() >= deadline {
                active = Some(row["running"] == true);
                break;
            }
            tokio::time::sleep(Duration::from_millis(160)).await;
        }
    }
    let r = c
        .job(
            &c.sid,
            "observe",
            json!({"op":"logs","pid":b["pid"],
        "stdoutOffset":b["stdoutOffset"].as_u64().unwrap_or_default(),
        "stderrOffset":b["stderrOffset"].as_u64().unwrap_or_default()}),
        )
        .route(&c.st)
        .await?;
    let mut out = pick(
        &r,
        &[
            "pid",
            "running",
            "exitCode",
            "exitCause",
            "nextStdout",
            "nextStderr",
            "truncated",
        ],
    );
    if let Some(running) = active {
        out["waitTimedOut"] = json!(running && r["running"] == true);
        out["hasMore"] = json!(!running && r["running"] == true);
    }
    // 字节游标由 Guest 定义，分片落在 UTF-8 字符中间时返回原始字节，不能用替换字符吞掉内容。
    for k in ["stdout", "stderr"] {
        text_or_bytes(&mut out, k, &decode(&r[k])?);
    }
    Ok(out)
}

async fn report(c: &Call, t: &Tool, b: &V, result: Result<V>) -> V {
    let mut out = match result {
        Ok(mut v) => {
            let failed = if v["exitCode"].as_i64().is_some_and(|n| n != 0) {
                Some(("command_failed", "命令退出码非零"))
            } else if v["events"]
                .as_array()
                .is_some_and(|events| events.iter().any(|e| e["type"] == "error"))
            {
                Some(("code_failed", "代码执行失败"))
            } else if v["status"].as_u64().is_some_and(|n| n >= 400) {
                Some(("endpoint_failed", "端点返回错误状态"))
            } else {
                None
            };
            if let Some((reason, message)) = failed {
                v["error"] = json!(Fault::new(422, reason, message));
            }
            v
        }
        Err(e) => {
            let mut v = json!({"error":e});
            // 读者中断和任务失败含义不同。允许重试观察，但不能推断原命令已退出或重放。
            if matches!(t.name, "command_wait" | "command_logs") && (e.code == 409 || e.code >= 500)
            {
                v["outcome"] = json!("unknown");
                v["retryable"] = json!(true);
            } else if e.code >= 500
                && !matches!(
                    t.name,
                    "sandbox_status"
                        | "sandbox_list"
                        | "snapshot_list"
                        | "command_logs"
                        | "command_wait"
                        | "command_list"
                        | "tools_search"
                )
            {
                v["outcome"] = json!("unknown");
                v["retryable"] = json!(false);
            }
            v
        }
    };
    if !c.sid.is_empty() {
        out["sandboxID"] = json!(c.sid);
    }
    if b["pid"].is_u64() {
        out["pid"] = b["pid"].clone();
    }
    out["requestID"] = json!(c.rid);
    let status = out["error"]["code"].as_u64().unwrap_or(200) as u16;
    let reason = out["error"]["reason"].as_str().unwrap_or("");
    // 业务失败也按真实原因计量。日志仅记录固定工具名，不写命令、文件、凭据或原始参数。
    if let Err(e) = observe::record(
        c,
        &format!("MCP {}", t.name),
        status,
        ((now() - c.arrived) * 1000.) as i32,
        reason,
        false,
    )
    .await
    {
        tracing::warn!(
            rid = c.rid,
            reason = e.reason,
            "MCP request telemetry failed"
        );
    }
    let raw = out.to_string();
    let text = if raw.len() <= 8192 {
        raw
    } else {
        format!(
            "{} · 完整结果见 structuredContent，requestID={}",
            t.name, c.rid
        )
    };
    json!({"content":[{"type":"text","text":text}],"structuredContent":out,"isError":status>=400})
}
