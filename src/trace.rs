//! 请求上下文仅携带平台元数据。命令、路径、环境、输出和上游任意 Header 均不进入诊断记录。
use crate::{gateway::Call, model::*, store::Store};
use axum::{
    Json,
    http::{HeaderMap, HeaderValue},
    response::{IntoResponse, Response},
};
use serde_json::{Value as V, json};
use std::{cell::RefCell, future::Future};
use tokio::sync::watch;

tokio::task_local! {
    static SPAN: RefCell<V>;
}

fn hex_id(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && value.bytes().any(|b| b != b'0')
}

pub fn begin(headers: &HeaderMap) -> V {
    // 仅接受 W3C v00 的单个完整字段，非法或重复字段视为新链路，绝不回显原文。
    let mut fields = headers.get_all("traceparent").iter();
    let raw = fields.next().and_then(|v| v.to_str().ok()).unwrap_or("");
    let (trace, parent, flags) = match raw.split('-').collect::<Vec<_>>().as_slice() {
        ["00", id, parent, flags]
            if fields.next().is_none()
                && hex_id(id, 32)
                && hex_id(parent, 16)
                && (hex_id(flags, 2) || *flags == "00") =>
        {
            (id.to_string(), Some(parent.to_string()), flags.to_string())
        }
        _ => (random(16), None, "01".to_owned()),
    };
    json!({"id":trace,"span":random(8),"parent":parent,"flags":flags,"stages":{},"started":now()})
}

pub fn header(span: &V) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "00-{}-{}-{}",
        span["id"].as_str().unwrap(),
        span["span"].as_str().unwrap(),
        span["flags"].as_str().unwrap()
    ))
    .unwrap()
}
pub fn current() -> V {
    SPAN.try_with(|s| s.borrow().clone())
        .unwrap_or_else(|_| begin(&HeaderMap::new()))
}
pub async fn scope<T>(span: V, work: impl Future<Output = T>) -> T {
    SPAN.scope(RefCell::new(span), work).await
}
fn update(f: impl FnOnce(&mut V)) {
    // 启动恢复、保留期清理也复用 Worker 方法，这些内部任务没有外部请求。
    let _ = SPAN.try_with(|s| f(&mut s.borrow_mut()));
}
pub fn stage(name: &str, ms: i32) {
    update(|s| s["stages"][name] = json!(ms));
}
pub fn payload(input: usize, output: Option<u64>) {
    // 统计 HTTP 消息体的字节数，不保存原始数据；流式响应在关闭时再回填输出大小。
    update(|s| {
        s["inputBytes"] = json!(input);
        s["outputBytes"] = json!(output);
    });
}
pub fn session(s: &Session, instance: &str, queue: i32) {
    update(|v| {
        v["worker"] = json!({"node":s.node,"instance":instance,"pool":s.cfg.pool,"sid":s.id,
            "generation":s.generation,"template":s.cfg.template,"build":s.cfg.build,
            "span":v["span"],"parent":v["parent"],"traceId":v["id"]});
        v["stages"]["queue"] = json!(queue);
    });
}
pub fn running(generation: u64, action: &str, ms: i32) {
    update(|v| {
        v["worker"]["generation"] = json!(generation);
        v["stages"][if action == "create" {
            "startup"
        } else {
            "wake"
        }] = json!(ms);
    });
}
pub fn executed(ms: i32, failed: bool, reply: &V) {
    update(|v| {
        v["stages"]["execute"] = json!(ms);
        if failed {
            v["failure"] = json!(if reply["error"] == 504
                || reply["events"].as_array().is_some_and(|a| a
                    .iter()
                    .any(|e| e["type"] == "error" && e["name"] == "TimeoutError"))
            {
                "timeout"
            } else {
                "failed"
            });
        }
        if let Some(code) = reply["exitCode"].as_i64() {
            v["exitCode"] = json!(code)
        }
        if let Some(pid) = reply["pid"].as_u64() {
            v["pid"] = json!(pid)
        }
    });
}

// 私有 RPC 只回传固定字段。这里连同 HTTP 错误一起记录，避免失败路径丢失排队时间。
pub fn worker_response(result: Result<V>) -> Response {
    let mut span = current();
    if !span["worker"].is_null() {
        let started = span["started"].clone();
        span["worker"]["started"] = started;
        span["worker"]["ended"] = json!(now());
        span["worker"]["failed"] = json!(result.is_err() || !span["failure"].is_null());
    }
    let mut response = result.map(Json).into_response();
    if let Ok(header) = HeaderValue::from_str(&span.to_string()) {
        response.headers_mut().insert("x-opensandbox-span", header);
    }
    response
}
pub fn receive(headers: &HeaderMap) {
    if let Some(child) = headers
        .get("x-opensandbox-span")
        .and_then(|h| serde_json::from_slice::<V>(h.as_bytes()).ok())
    {
        update(|v| {
            if child["id"] != v["id"] || child["parent"] != v["span"] {
                return;
            }
            for name in ["worker", "failure", "exitCode", "pid"] {
                if !child[name].is_null() {
                    v[name] = child[name].clone()
                }
            }
            if let Some(stages) = child["stages"].as_object() {
                for (name, ms) in stages {
                    v["stages"][name] =
                        json!(v["stages"][name].as_i64().unwrap_or(0) + ms.as_i64().unwrap_or(0));
                }
            }
        })
    }
}

pub fn record(status: u16, ms: i32, stream: bool) -> (V, String) {
    let mut v = current();
    let outcome = match status {
        408 | 504 => "timeout",
        400..=499 => "rejected",
        // 服务故障与已经成功建流、但命令自身执行失败要能单独统计。
        500.. => "service_error",
        _ if stream => "streaming",
        _ => v["failure"].as_str().unwrap_or("success"),
    }
    .to_string();
    v["stages"]["headers"] = json!(ms);
    if !stream {
        v["ended"] = json!(now())
    }
    (v, outcome)
}

// 协议帧不携带内部统计字段。生产者只回传终态，网关关闭读流时一并落库，防止首帧 200 掩盖执行失败。
#[derive(Clone)]
pub struct Process {
    pub pid: i64,
    pub terminal: watch::Receiver<Option<(&'static str, Option<i64>)>>,
}

pub async fn finish(
    st: &Store,
    rid: &str,
    process: &Process,
    reader: &str,
    arrived: f64,
    output_bytes: u64,
    frames: Option<(i32, i32)>,
) {
    let terminal = *process.terminal.borrow();
    let (outcome, exit) = terminal.unwrap_or((
        if reader == "complete" {
            "unknown"
        } else {
            reader
        },
        None,
    ));
    let ms = ((now() - arrived) * 1000.) as i32;
    let fields = json!({"pid":process.pid,"exitCode":exit,"reader":reader,"outputBytes":output_bytes,"ended":now()});
    let mut stages = json!({});
    if let Some((first, last)) = frames {
        stages["firstFrame"] = json!(first);
        if reader == "complete" {
            stages["lastFrame"] = json!(last);
        }
    }
    if sqlx::query(
        "UPDATE requests SET outcome=$2, ms=$3, trace=jsonb_set(trace||$4::jsonb,
        '{stages}',trace->'stages'||$5::jsonb||jsonb_build_object('stream',greatest($3-ms,0)))
        WHERE rid=$1 AND outcome='streaming'",
    )
    .bind(rid)
    .bind(outcome)
    .bind(ms)
    .bind(fields)
    .bind(stages)
    .execute(&st.db)
    .await
    .is_err()
    {
        tracing::warn!(rid, "stream telemetry failed");
    } else {
        crate::otlp::enqueue(rid);
    }
}

pub async fn evidence(c: &Call, rid: &str, export: bool) -> Result<V> {
    if export {
        c.user.operator()?
    }
    // 只选可交接的身份、时间和资源字段。审计备注、控制参数、告警正文和会话原始文档均不出现在导出包。
    let mut evidence:V=sqlx::query_scalar("SELECT jsonb_build_object(
        'request',jsonb_build_object('rid',r.rid,'team',r.team,'sid',r.sid,'account',r.account,'ts',r.ts,
            'route',r.route,'status',r.status,'reason',r.reason,'ms',r.ms,'outcome',r.outcome,'trace',r.trace),
        'events',coalesce((SELECT jsonb_agg(jsonb_build_object('ts',e.ts,'sid',e.sid,'action',e.action,
            'state',e.state,'ms',e.ms,'seq',e.seq) ORDER BY e.seq) FROM events e WHERE e.rid=r.rid),'[]'::jsonb),
        'audit',coalesce((SELECT jsonb_agg(jsonb_build_object('ts',a.ts,'actor',a.actor,'action',a.action)
            ORDER BY a.seq) FROM audit a WHERE a.rid=r.rid),'[]'::jsonb),
        'incidents',coalesce((SELECT jsonb_agg(jsonb_build_object('id',i.id,'state',i.state,'reason',i.reason,
            'first',i.first_at,'last',i.last_at,'assignee',i.assignee)) FROM incidents i WHERE i.rid=r.rid),'[]'::jsonb),
        'session',(SELECT jsonb_build_object('state',s.state,'node',s.node,'pool',s.doc->'cfg'->'pool',
            'generation',s.doc->'generation','revision',s.revision,'computeSeconds',
            (s.doc->>'elapsed')::float8 + CASE WHEN (s.doc->>'metered')::float8>0 THEN
            greatest(0,$2-(s.doc->>'metered')::float8) ELSE 0 END) FROM sessions s
            WHERE s.id=r.sid AND (s.team=r.team OR r.team='')))
        FROM requests r WHERE r.rid=$1")
        .bind(rid).bind(now()).fetch_one(&c.st.db).await?;
    if export {
        let body = c.body()?;
        let reason = label(&body, "reason", 300)?;
        c.st.audit(&c.user, "trace.export", rid, reason, &c.rid)
            .await?;
        evidence["export"] = json!({"actor":c.user.actor,"ts":now(),"request":c.rid});
    }
    Ok(evidence)
}
