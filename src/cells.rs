//! E2B Code Interpreter 的执行流。只向 Worker 提交一次，后续轮询不唤醒、不续租、不重复执行。
use crate::{
    e2b,
    gateway::{Call, bytes},
    model::*,
};
use axum::{
    body::{Body, Bytes},
    response::Response,
};
use serde_json::{Value as V, json};
use std::{convert::Infallible, time::Duration};
use tokio_stream::wrappers::ReceiverStream;

pub const NDJSON: &str = "application/x-ndjson";

fn frame(data: &mut Vec<u8>, v: &V) {
    data.extend_from_slice(v.to_string().as_bytes());
    data.push(b'\n');
}

pub async fn execute(c: &Call) -> Result<Response> {
    let body = c.body()?;
    let mut task = e2b::cell(&body)?;
    let seconds = task["seconds"].as_f64().unwrap_or(60.);
    // JS SDK 的 timeoutMs 只设置客户端等待，不随请求发送。节点从零扩容时，
    // 缺省的 60 秒留给客体执行。显式 seconds 仍是包含排队和唤醒的总预算。
    let include_wake = !body["seconds"].is_null() || !crate::ack::enabled();
    if include_wake {
        task["_deadline"] = json!(c.arrived + seconds);
    }
    task["execution_id"] = json!(c.rid);
    let start = c.guest(task).await?;
    let deadline = if include_wake { c.arrived } else { now() } + seconds;
    let mut data = Vec::new();
    // 内容寻址的旧镜像仍会发送完整 events。不能为了升级协议重跑已经执行过的旧单元。
    if let Some(events) = start["events"].as_array() {
        for event in events {
            frame(&mut data, event);
        }
        return Ok(bytes(NDJSON, data));
    }
    let ctx = start["context_id"]
        .as_str()
        .ok_or_else(|| Fault::worker("解释器未返回上下文"))?;
    frame(
        &mut data,
        &json!({"type":"number_of_executions","execution_count":start["execution_count"],
        "execution_id":c.rid,"context_id":ctx}),
    );
    let poll = c.job(
        &c.sid,
        "observe",
        json!({"op":"code_poll","execution_id":c.rid}),
    );
    let cancel = c.job(
        &c.sid,
        "observe",
        json!({"op":"code_cancel","execution_id":c.rid,"context_id":ctx,"abandon":true}),
    );
    let st = c.st.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, Infallible>>(1);
    tokio::spawn(async move {
        let mut total = 0;
        let mut done = false;
        let mut failed = false;
        loop {
            if !data.is_empty()
                && tx
                    .send(Ok(Bytes::from(std::mem::take(&mut data))))
                    .await
                    .is_err()
            {
                break;
            }
            if done {
                return;
            }
            if tx.is_closed() {
                break;
            }
            let response = poll.route(&st).await;
            if let Ok(v) = &response
                && let Some(events) = v["events"].as_array()
            {
                for event in events {
                    frame(&mut data, event);
                    failed |= event["type"] == "error";
                }
                total += data.len();
                done = v["done"] == true;
                if total <= 2 * 1024 * 1024 && (done || now() < deadline + 2.) {
                    if done {
                        frame(
                            &mut data,
                            &json!({"type":"done","status":if failed {"error"} else {"ok"},"execution_id":poll.rid}),
                        );
                    } else if data.is_empty() {
                        tokio::select! {
                            _=tx.closed()=>break,
                            _=tokio::time::sleep(Duration::from_millis(80))=>{},
                        }
                    }
                    continue;
                }
            }
            // 观察中断可能已经有副作用。只终止同一请求，不把通信中断伪装成正常完成。
            data.clear();
            frame(
                &mut data,
                &json!({"type":"error","name":"ExecutionInterrupted","value":"执行结果未确认，请检查实例状态及已有产物","traceback":""}),
            );
            frame(
                &mut data,
                &json!({"type":"done","status":"unknown","execution_id":poll.rid}),
            );
            let _ = tx.send(Ok(Bytes::from(data))).await;
            break;
        }
        // SDK 的 timeoutMs 只在客户端中止 HTTP body。断流与撤权均按原请求号取消，迟到不会误杀下一轮。
        let _ = cancel.route(&st).await;
    });
    Ok(bytes(NDJSON, Body::from_stream(ReceiverStream::new(rx))))
}
