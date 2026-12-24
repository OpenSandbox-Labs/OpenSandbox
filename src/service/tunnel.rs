//! Worker 侧只接受内部 API 的单连接升级。端口取自当前沙箱策略，不暴露任意主机或网络地址。
use super::allowed;
use crate::{
    auth::header,
    lifecycle::elapsed,
    model::*,
    store::Store,
    worker::{Endpoint, Worker, signature},
};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value as V;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    process::Child,
    sync::{Mutex, watch},
    time::timeout,
};

#[derive(Default)]
pub struct Streams(Mutex<HashMap<(String, u16), watch::Sender<()>>>);
impl Streams {
    pub async fn active(&self, sid: &str) -> bool {
        self.0
            .lock()
            .await
            .iter()
            .any(|((id, _), tx)| id == sid && tx.receiver_count() > 0)
    }
    pub async fn close(&self, sid: &str, network: Option<&V>) {
        // 持有实例操作锁期间禁止新接入。旧连接全部关闭后才允许执行检查点或返回撤权成功。
        let revoked: Vec<_> = self
            .0
            .lock()
            .await
            .extract_if(|(id, p), _| id == sid && !network.is_some_and(|n| allowed(n, *p)))
            .map(|(_, tx)| tx)
            .collect();
        for tx in revoked {
            let _ = tx.send(());
            tx.closed().await;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Target {
    team: String,
    sid: String,
    port: u16,
    rid: String,
    // 代理鉴权后仍可能被并发暂停，最终投递处必须阻止受限授权拉起计算。
    running_only: bool,
}
async fn open(w: &Worker, t: Target) -> Result<(Child, u64, watch::Receiver<()>)> {
    let _lock = w.guard(&t.sid).lock().await;
    w.registered_pool().await?;
    let mut s = w.st.get(&t.team, &t.sid).await?;
    if s.node != w.st.node || s.cfg.trial {
        return Err(Fault::absent());
    }
    if t.running_only && (s.state != "running" || s.light_sleep) {
        return Err(Fault::conflict("仅能访问运行中的沙箱"));
    }
    if !allowed(&s.cfg.network, t.port) {
        return Err(Fault::new(403, "port_denied", "端口未授权"));
    }
    if (s.state == "running" && s.deadline <= now()) || (s.state == "paused" && s.expires <= now())
    {
        w.expire(&mut s, &t.rid).await?;
        return Err(Fault::conflict("租约或保留期已到，请确认实例状态"));
    }
    let start = Instant::now();
    w.connect(&mut s, None, true, &t.rid).await?;
    if s.cfg.image != w.e.image {
        // 恢复快照仍会使用创建时的镜像。只在未投递业务请求前判断旧 Guest 能力。
        let id = t.sid.clone();
        let feature = w
            .io(move |e| e.rpc(&id, &serde_json::json!({"op":"port_version"})))
            .await?;
        if feature["version"] != 1 {
            return Err(Fault::new(
                501,
                "legacy_guest",
                "旧运行时仅支持 GET 预览，请用新镜像创建实例",
            ));
        }
    }
    let io = {
        // 与普通操作共享运行时启动名额，已连接的流只继续持有网关并发。
        let _slot = w.slots.acquire().await.map_err(|_| Fault::busy())?;
        w.e.port_stream(&t.sid, t.port).await?
    };
    s.last = now();
    s.calls += 1;
    w.st.save(&mut s, "running", "port_open", &t.rid, elapsed(start))
        .await?;
    let guard = w
        .streams
        .0
        .lock()
        .await
        .entry((t.sid, t.port))
        .or_insert_with(|| watch::channel(()).0)
        .subscribe();
    Ok((io, s.generation, guard))
}

const PROTOCOL: &str = "opensandbox-port";
pub async fn accept(State(w): State<Arc<Worker>>, mut req: Request) -> Result<Response> {
    if header(req.headers(), "upgrade") != PROTOCOL {
        return Err(Fault::denied());
    }
    let upgrade = hyper::upgrade::on(&mut req);
    let (parts, body) = req.into_parts();
    let raw = to_bytes(body, 2048).await.map_err(|_| Fault::denied())?;
    // 回环地址可能复用。只向当前 Worker 任期签发端口握手，任务签名无法用作端口凭据。
    if !equal(
        header(&parts.headers, "x-opensandbox-worker"),
        &signature(&w.st, &w.st.instance, "port", &raw),
    ) {
        return Err(Fault::denied());
    }
    let t: Target = serde_json::from_slice(&raw)?;
    if !safe_id(&t.sid) || !safe_id(&t.team) || !safe_id(&t.rid) || t.port == 0 {
        return Err(Fault::denied());
    }
    let key = (t.sid.clone(), t.port);
    let worker = w.clone();
    // 握手断开也必须让已开始的自动唤醒走到持久终态。
    let (mut port, generation, mut stop) = tokio::spawn(async move { open(&worker, t).await })
        .await
        .map_err(|_| Fault::worker("端口启动中断"))??;
    tokio::spawn(async move {
        let copy = async {
            if let Ok(Ok(conn)) = timeout(Duration::from_secs(5), upgrade).await {
                let mut net = TokioIo::new(conn);
                // HTTP/WS 上游完成或调用者离开都要关闭两端，不能半关闭后等待静默的 SSE。
                let (mut rx, mut tx) = tokio::io::split(&mut net);
                let mut reader = port.stdout.take().unwrap();
                let mut writer = port.stdin.take().unwrap();
                tokio::select! {
                    _ = tokio::io::copy(&mut rx, &mut writer) => {},
                    _ = tokio::io::copy(&mut reader, &mut tx) => {},
                }
            }
        };
        tokio::select! {
            _=stop.changed()=>{},
            _=timeout(Duration::from_secs(610),copy)=>{},
        }
        drop(port.stdin.take());
        drop(port.stdout.take());
        if timeout(Duration::from_secs(2), port.wait()).await.is_err() {
            let _ = port.kill().await;
        }
        drop(stop);
        let mut all = w.streams.0.lock().await;
        if all.get(&key).is_some_and(|tx| tx.receiver_count() == 0) {
            all.remove(&key);
        }
    });
    let mut reply = (
        StatusCode::SWITCHING_PROTOCOLS,
        [("connection", "upgrade"), ("upgrade", PROTOCOL)],
    )
        .into_response();
    reply
        .headers_mut()
        .insert("x-opensandbox-generation", generation.into());
    Ok(reply)
}

pub async fn connect(
    st: &Store,
    s: &Session,
    port: u16,
    rid: &str,
    running_only: bool,
) -> Result<(reqwest::Upgraded, u64)> {
    let (worker_port,instance):(i32,String)=sqlx::query_as("SELECT port,instance FROM nodes WHERE id=$1 AND heartbeat>$2 AND heartbeat>=extract(epoch FROM pg_postmaster_start_time())")
        .bind(&s.node).bind(now()-15.)
        .fetch_optional(&st.db).await?.ok_or_else(||Fault::worker("执行节点已失联，等待原节点恢复"))?;
    let body = serde_json::to_vec(&Target {
        team: s.team.clone(),
        sid: s.id.clone(),
        port,
        rid: rid.into(),
        running_only,
    })?;
    // 沙箱端口只进入签名正文。RPC 使用原会话所属 Worker 的注册端口和部署路由。
    let reply = Endpoint::registered(&s.node, worker_port, instance)?
        .post(st, "port", body)?
        .header("connection", "upgrade")
        .header("upgrade", PROTOCOL)
        .send()
        .await
        .map_err(|_| Fault::worker("执行节点不可达"))?;
    if reply.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(reply
            .json::<Fault>()
            .await
            .unwrap_or_else(|_| Fault::worker("执行节点未接受端口连接")));
    }
    let generation = header(reply.headers(), "x-opensandbox-generation")
        .parse()
        .map_err(|_| Fault::worker("实例代次缺失"))?;
    Ok((
        reply
            .upgrade()
            .await
            .map_err(|_| Fault::worker("端口连接失败"))?,
        generation,
    ))
}
