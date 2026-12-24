//! 可选的本机 OTLP/HTTP JSON 出口。仅队列化已落库的请求号，不携带用户请求体、地址或凭据。
use crate::{model::*, observe, store::*};
use serde_json::{Value as V, json};
use std::{sync::OnceLock, time::Duration};
use tokio::sync::mpsc;

static QUEUE: OnceLock<mpsc::Sender<String>> = OnceLock::new();

pub fn enqueue(rid: &str) {
    if let Some(sender) = QUEUE.get()
        && sender.try_send(rid.to_owned()).is_err()
    {
        tracing::warn!("OTLP queue full; trace retained locally");
    }
}
pub fn start(st: Store) {
    let target = port("OPENSANDBOX_OTLP_PORT", 0);
    if target == 0 {
        return;
    }
    let (sender, mut rx) = mpsc::channel(1024);
    if QUEUE.set(sender).is_err() {
        return;
    }
    tokio::spawn(async move {
        let endpoint = format!("{}/v1/traces", url(target));
        let mut ids = Vec::with_capacity(64);
        while rx.recv_many(&mut ids, 64).await > 0 {
            if let Err(e) = send(&st, &endpoint, &ids).await {
                tracing::warn!(reason = e.reason, "trace export failed");
                let _ = observe::incident(
                    &st,
                    "",
                    "",
                    "trace_delivery",
                    "warning",
                    "链路导出失败，原请求记录仍可在运维台查询",
                    "",
                )
                .await;
            }
            ids.clear();
        }
    });
}

fn nanos(v: &V) -> String {
    ((v.as_f64().unwrap_or_default() * 1e9) as u64).to_string()
}

async fn send(st: &Store, endpoint: &str, ids: &[String]) -> Result<()> {
    // 高基数请求号只用作私有链路关联。不要加入命令、文件名、可任意填写的标签或错误文案。
    let rows: Vec<(String, String, String, i32, V)> = sqlx::query_as(
        "SELECT rid,route,outcome,status,trace
        FROM requests WHERE rid=ANY($1) AND outcome<>'streaming'
        AND right(trace->>'flags',1) IN ('1','3','5','7','9','b','d','f')",
    )
    .bind(ids)
    .fetch_all(&st.db)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut spans = vec![];
    for (rid, route, outcome, status, trace) in rows {
        let mut span = json!({"traceId":trace["id"],"spanId":trace["span"],"kind":2,"name":route,"flags":1,
            "startTimeUnixNano":nanos(&trace["started"]),"endTimeUnixNano":nanos(&trace["ended"]),
            "attributes":[{"key":"opensandbox.request.id","value":{"stringValue":rid}},
                {"key":"http.response.status_code","value":{"intValue":status.to_string()}},
                {"key":"opensandbox.outcome","value":{"stringValue":outcome}}],
            "status":{"code":if matches!(outcome.as_str(),"failed"|"service_error"|"timeout"|"unknown"){2}else{0}}});
        if !trace["parent"].is_null() {
            span["parentSpanId"] = trace["parent"].clone()
        }
        spans.push(span);
        let worker = &trace["worker"];
        if !worker["span"].is_null() {
            spans.push(json!({"traceId":trace["id"],"spanId":worker["span"],"parentSpanId":trace["span"],
                "name":"worker.job","kind":2,"flags":1,"startTimeUnixNano":nanos(&worker["started"]),
                "endTimeUnixNano":nanos(&worker["ended"]),"status":{"code":if worker["failed"]==true{2}else{0}}}));
        }
    }
    let payload = json!({"resourceSpans":[{"resource":{"attributes":[
        {"key":"service.name","value":{"stringValue":"opensandbox"}}]},
        "scopeSpans":[{"scope":{"name":"opensandbox.runtime"},"spans":spans}]}]});
    // 接收器故障不阻塞业务。只对暂时性错误重试一次，部分拒收不可整批重发。
    for attempt in 0..2 {
        let response = st
            .http
            .post(endpoint)
            .timeout(Duration::from_secs(2))
            .json(&payload)
            .send()
            .await;
        if attempt == 0
            && !response
                .as_ref()
                .is_ok_and(|r| !matches!(r.status().as_u16(), 429 | 502..=504))
        {
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        let mut response = response.map_err(|_| Fault::busy())?;
        if response.status().as_u16() != 200 {
            return Err(Fault::busy());
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Fault::busy())? {
            if raw.len() + chunk.len() > 65536 {
                return Err(Fault::busy());
            }
            raw.extend_from_slice(&chunk);
        }
        let reply: V = serde_json::from_slice(&raw)?;
        let rejected = &reply["partialSuccess"]["rejectedSpans"];
        if !reply.is_object() || (!rejected.is_null() && rejected != 0 && rejected != "0") {
            return Err(Fault::busy());
        }
        sqlx::query(
            "UPDATE incidents SET state='resolved',resolved_at=$1
            WHERE team='' AND reason='trace_delivery' AND resolved_at IS NULL",
        )
        .bind(now())
        .execute(&st.db)
        .await?;
        return Ok(());
    }
    Err(Fault::busy())
}
