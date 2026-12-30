//! Worker 默认只监听回环。独立 API 通过管理员配置的私网服务地址调度，不需要持有工作盘。
mod archive;
pub(crate) mod mtls;
pub(crate) mod pressure;
mod routes;
use crate::{disk, engine::Engine, lifecycle::due, model::*, observe, scheduler, store::*};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::HeaderMap,
    routing::{get, post},
};
use hmac::{Hmac, Mac};
pub(crate) use routes::validate_routes;
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs::{self, File},
    hash::{Hash, Hasher},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Mutex, Semaphore},
};

pub struct Endpoint {
    origin: String,
    instance: String,
}

impl Endpoint {
    // 同一私网服务可能由新任期接管。任务和端口升级共用签名边界，客户端不能指定目标地址。
    pub(crate) fn post(
        &self,
        st: &Store,
        route: &'static str,
        body: Vec<u8>,
    ) -> Result<reqwest::RequestBuilder> {
        let tls = mtls::client().map_err(|_| Fault::worker("执行节点证书不可用"))?;
        let origin = if tls.is_some() {
            self.origin.replacen("http://", "https://", 1)
        } else {
            self.origin.clone()
        };
        Ok(tls
            .as_ref()
            .unwrap_or(&st.http)
            .post(format!("{origin}/internal/{route}"))
            .header(
                "x-opensandbox-worker",
                signature(st, &self.instance, route, &body),
            )
            .body(body))
    }
}

// 请求绑定命名空间、任期、操作和原文，不把服务密钥发给监听者。
pub(crate) fn signature(st: &Store, instance: &str, route: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(st.worker_key.as_bytes()).unwrap();
    mac.update(format!("{}:{instance}:{route}:", st.ns).as_bytes());
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Job {
    pub sid: String,
    pub team: String,
    pub op: String,
    pub args: V,
    pub rid: String,
    pub admin: bool,
}
impl Job {
    pub fn new(team: &str, sid: &str, op: &str, args: V, rid: &str) -> Self {
        Self {
            sid: sid.into(),
            team: team.into(),
            op: op.into(),
            args,
            rid: rid.into(),
            admin: false,
        }
    }
    pub async fn send(&self, st: &Store, target: Endpoint) -> Result<V> {
        let body = serde_json::to_vec(self)?;
        let reply = target
            .post(st, "job", body)?
            .header("content-type", "application/json")
            .header(
                "traceparent",
                crate::trace::header(&crate::trace::current()),
            )
            .send()
            .await
            .map_err(|_| Fault::worker("执行节点不可达，操作结果需核对"))?;
        crate::trace::receive(reply.headers());
        if !reply.status().is_success() {
            return Err(reply
                .json::<Fault>()
                .await
                .unwrap_or_else(|_| Fault::worker("节点拒绝执行任务")));
        }
        reply
            .json()
            .await
            .map_err(|_| Fault::worker("节点回包异常"))
    }
    pub async fn route(&self, st: &Store) -> Result<V> {
        let target: (String,i32,String,bool) = sqlx::query_as(
            "SELECT n.id,n.port,n.instance,n.heartbeat>$3 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
            FROM sessions s JOIN nodes n ON s.node=n.id
            WHERE s.id=$1 AND s.team=$2 AND s.state<>'deleted'",
        )
        .bind(&self.sid)
        .bind(&self.team)
        .bind(now()-15.)
        .fetch_one(&st.db)
        .await?;
        // 只在投递前确认离线时改路由。发送失败的写请求结果未知，不能自动重放。
        if !target.3 && matches!(self.op.as_str(), "connect" | "call") {
            let endpoint = scheduler::takeover(st, self, &target.0).await?;
            return self.send(st, endpoint).await;
        }
        self.dispatch(st, target).await
    }
    pub async fn on_node(&self, st: &Store, node: &str) -> Result<V> {
        let target = sqlx::query_as("SELECT id,port,instance,heartbeat>$2 AND heartbeat>=extract(epoch FROM pg_postmaster_start_time())
            FROM nodes WHERE id=$1")
            .bind(node)
            .bind(now()-15.)
            .fetch_one(&st.db)
            .await?;
        self.dispatch(st, target).await
    }
    async fn dispatch(
        &self,
        st: &Store,
        (node, port, instance, online): (String, i32, String, bool),
    ) -> Result<V> {
        // 停调不影响已有会话。数据库重启会释放租约，在原节点重新报到前不向旧地址发送任务。
        if !online {
            return Err(Fault::worker("执行节点已失联，等待原节点恢复"));
        }
        self.send(st, Endpoint::registered(&node, port, instance)?)
            .await
    }
}

pub struct Reserved<'a>(&'a AtomicU64, u64);
impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::AcqRel);
    }
}
pub struct Worker {
    pub bridges: crate::outbound::Bridges,
    pending_bytes: AtomicU64,
    pressure: tokio::sync::watch::Receiver<V>,
    pub st: Store,
    pub e: Engine,
    pub streams: crate::service::Streams,
    pub storage: Mutex<HashMap<String, std::sync::Weak<crate::checkpoint::remote::RestoreBatch>>>,
    locks: Vec<Mutex<()>>,
    pub(crate) slots: Arc<Semaphore>,
    samples: Mutex<HashMap<String, (f64, Stats)>>,
}
impl Worker {
    // 弹性实例已按上限预留配额，但紧急水位时不可继续放大实际内存占用。
    pub(crate) fn allows_memory_growth(&self, extra: u64) -> bool {
        let p = self.pressure.borrow();
        matches!(
            p["stage"].as_str(),
            Some("normal" | "reclaim" | "stop" | "migrate" | "pause")
        ) && p["observedAt"]
            .as_f64()
            .is_some_and(|at| (now() - 15. ..=now() + 2.).contains(&at))
            && p["headroomBytes"]
                .as_u64()
                .is_some_and(|bytes| bytes >= extra)
    }

    pub fn reserve_space(&self, bytes: u64) -> Result<Reserved<'_>> {
        // 快照临时副本共享同一文件系统。并行操作不能把同一份剩余容量重复计入。
        let free = disk::space(&self.e.root)?.1.saturating_sub(MIN_FREE);
        self.pending_bytes
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |v| {
                v.checked_add(bytes).filter(|&n| n <= free)
            })
            .map_err(|_| Fault::new(503, "storage", "节点可用空间不足，未开始快照复制"))?;
        Ok(Reserved(&self.pending_bytes, bytes))
    }
    async fn supervise(&self, conn: &mut sqlx::PgConnection) -> anyhow::Result<()> {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            tokio::time::timeout(Duration::from_secs(6), self.heartbeat(conn)).await??;
        }
    }
    pub fn guard(&self, id: &str) -> &Mutex<()> {
        let mut h = DefaultHasher::new();
        id.hash(&mut h);
        &self.locks[h.finish() as usize % self.locks.len()]
    }
    pub async fn io<T: Send + 'static>(
        &self,
        f: impl FnOnce(Engine) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Fault::busy())?;
        let e = self.e.clone();
        tokio::task::spawn_blocking(move || {
            let _hold = permit;
            f(e)
        })
        .await
        .map_err(|_| Fault::worker("节点任务中断"))?
    }
    pub(crate) async fn usage(&self, sid: &str) -> Result<Stats> {
        let id = sid.to_owned();
        self.io(move |e| disk::usage(&id, &e.active_work(&id)?))
            .await
    }
    async fn recover(&self) -> Result<()> {
        // 此时已独占节点且尚未接流量，清除上次强制退出未释放的分支临时输入。
        disk::remove(&self.e.root.join("restoring"))?;
        let sessions = self.st.list(None, Some(&self.st.node)).await?;
        let live = self.io(|e| e.live()).await?;
        // 严格限制在该节点、该命名空间自己的 runsc 根内。
        for sid in live {
            if !sessions.iter().any(|s| s.id == sid) {
                self.io(move |e| e.delete(&sid)).await?;
            }
        }
        // 客体退出后节点可能在卸载前失联。接管后重启只清理本节点遗留的挂载，
        // 不按全局会话 ID 删除其他节点正在使用的 cgroup 或共享检查点。
        let owned: std::collections::HashSet<_> = sessions.iter().map(|s| s.id.clone()).collect();
        self.io(move |e| {
            for entry in fs::read_dir(&e.root)? {
                let entry = entry?;
                let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if entry.file_type()?.is_dir()
                    && id
                        .strip_prefix("rl-")
                        .is_some_and(|v| v.len() == 20 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                    && !owned.contains(&id)
                {
                    e.detach(&id)?;
                }
            }
            Ok(())
        })
        .await?;
        self.reconcile_storage().await?;
        for mut s in sessions {
            let spec = self.e.bundle(&s.id).join("config.json");
            if spec.exists() {
                fs::remove_file(spec)?;
            }
            // SIGKILL 可能跳过 RAII，接管时清理恢复和在线快照留下的临时明文。
            let bundle = self.e.bundle(&s.id);
            if bundle.is_dir() {
                for entry in fs::read_dir(&bundle)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.as_encoded_bytes();
                    if name.starts_with(b"unsealing-") || name.starts_with(b"capturing-") {
                        disk::remove(&entry.path())?;
                    }
                }
            }
            if let Err(e) = self.reconcile(&mut s, "startup").await {
                tracing::warn!(sid = s.id, reason = e.reason, "recovery deferred")
            }
        }
        sqlx::query(
            "UPDATE commands SET status='unknown',finished=$2 WHERE status='running'
            AND sid IN (SELECT id FROM sessions WHERE node=$1)",
        )
        .bind(&self.st.node)
        .bind(now())
        .execute(&self.st.db)
        .await?;
        Ok(())
    }
    async fn claim(&self) -> Result<sqlx::PgConnection> {
        // 数据库锁必须先于接管，且整段任期使用同一物理连接，绝不能把持锁连接归还连接池。
        let mut conn = self.st.db.acquire().await?.detach();
        let ok: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
            .bind(self.st.key(&self.st.node))
            .fetch_one(&mut conn)
            .await?;
        if !ok {
            return Err(Fault::conflict("执行节点标识已在使用"));
        }
        // 同名节点换了数据盘时禁止自动接管，空目录不能视为客户数据已经丢失。
        let path = self.e.root.join("identity");
        if !path.exists() {
            disk::atomic(&path, &json!(random(24)))?;
        }
        let storage: String = serde_json::from_reader(File::open(path)?)?;
        // 首次注册即可指定归属，避免节点先进入开放池再迁移。重启只接管原池，不允许越过管理员改绑。
        let mut tx = sqlx::Connection::begin(&mut conn).await?;
        let pool = crate::pools::registration(&mut tx, &self.st.node).await?;
        let changed=sqlx::query("INSERT INTO nodes(id,port,instance,image,heartbeat,limits,health,storage_id,pool)
            SELECT $1,$2,$3,$4,0,$5,$6,$7,id FROM pools
            WHERE id=$8 AND kind=$9
            ON CONFLICT(id) DO UPDATE SET port=excluded.port,
            instance=excluded.instance,image=excluded.image,heartbeat=0,health=excluded.health,storage_id=excluded.storage_id,revision=nodes.revision+1
            WHERE (nodes.storage_id IS NULL OR nodes.storage_id=excluded.storage_id)
            AND nodes.pool=excluded.pool")
            .bind(&self.st.node).bind(worker_port() as i32).bind(&self.st.instance).bind(&self.e.image)
            .bind(scheduler::node_limits()).bind(self.health()?).bind(digest(storage)).bind(pool)
            .bind("gvisor").execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Fault::conflict(
                "节点原有数据盘身份不匹配或指定资源池不可用",
            ));
        }
        crate::node_identity::check_claim(&self.st, &mut tx).await?;
        tx.commit().await?;
        Ok(conn)
    }

    pub fn health(&self) -> Result<V> {
        let (total, free) = disk::space(&self.e.root)?;
        // 稀疏 XFS 的剩余容量与承载它的宿主分区可能不同，调度时需要同时满足。
        let (xfs_total, xfs_free) = disk::space(&disk::xfs::root())?;
        let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |key: &str| {
            mem.lines()
                .find(|line| line.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024
        };
        let load = fs::read_to_string("/proc/loadavg")?
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok());
        Ok(
            json!({"juicefs":disk::juice::root().is_ok(),"imageBytes":self.e.image_bytes,"storageFree":free,"storageTotal":total,"xfsTotal":xfs_total,"xfsFree":xfs_free,"memoryAvailable":kb("MemAvailable:"),
            "memoryPressure":self.pressure.borrow().clone(),
            "reclaim":crate::disk::reclaim::counters(),
            "restoreProfile":crate::pressure::profile(),
            "memoryTotal":kb("MemTotal:"),"cores":std::thread::available_parallelism().map_or(1,usize::from),
            "load":load,"slots":self.slots.available_permits(),
            "runtime":"gVisor · systrap",
            "recoveryDomain":crate::checkpoint::domain()?,
            "placement":crate::placement::health(&self.e.image),
            "desktopImage":crate::desktop::image_for(&self.e.image),
            "runtimeAvailable":self.e.runtime_available(),
            "cgroupV2":std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").exists()}),
        )
    }
    async fn heartbeat(&self, conn: &mut sqlx::PgConnection) -> Result<()> {
        if crate::node_identity::renew(self, conn).await? {
            return Ok(());
        }
        let result = sqlx::query(
            "UPDATE nodes SET heartbeat=$1,health=$2 WHERE id=$3 AND instance=$4
                AND (heartbeat=0 OR heartbeat>$1-15)",
        )
        .bind(now())
        .bind(self.health()?)
        .bind(&self.st.node)
        .bind(&self.st.instance)
        .execute(&mut *conn)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Fault::conflict("当前节点租约已过期"));
        }
        Ok(())
    }
    pub(crate) async fn registered_pool(&self) -> Result<String> {
        // 长时间停顿后，积压的请求可能先于心跳任务获得调度，必须再核对实际任期。
        sqlx::query_scalar(
            "SELECT pool FROM nodes WHERE id=$1 AND instance=$2
            AND heartbeat>$3 AND heartbeat>=extract(epoch FROM pg_postmaster_start_time())",
        )
        .bind(&self.st.node)
        .bind(&self.st.instance)
        .bind(now() - 15.)
        .fetch_optional(&self.st.db)
        .await?
        .ok_or_else(|| Fault::worker("执行节点租约已过期"))
    }

    async fn sweep(self: &Arc<Self>, tick: u64) -> Result<()> {
        if tick.is_multiple_of(5) && crate::builds::image::remote() {
            let worker = self.clone();
            tokio::spawn(async move {
                if let Err(err) = crate::recovery::recover_offline(&worker.st).await {
                    tracing::warn!(reason = err.reason, "offline recovery deferred");
                }
            });
        }
        // 休眠期间只按到期时间唤起控制面回收，避免每秒读回整批休眠会话。
        let rows: Vec<V> = sqlx::query_scalar(
            "SELECT doc FROM sessions WHERE node=$1 AND state<>'deleted'
            AND (active OR expires<=$2) AND (state<>'deleting' OR NOT EXISTS
            (SELECT 1 FROM deletion_receipts r WHERE r.sid=sessions.id AND r.retry_at>$2))",
        )
        .bind(&self.st.node)
        .bind(now())
        .fetch_all(&self.st.db)
        .await?;
        let sessions = rows
            .into_iter()
            .map(serde_json::from_value::<Session>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for item in &sessions {
            self.bridges.ensure(&self.e, &self.st, item);
            let unstable = matches!(
                &*item.state,
                "starting" | "pausing" | "copying" | "resuming" | "resizing" | "deleting"
            );
            if item.state == "starting" && now() - item.changed < 15. {
                continue;
            }
            let lost =
                matches!(item.state.as_str(), "running" | "warm") && !disk::populated(&item.id);
            let sample_scale = item.state == "running" && item.cfg.autoscaling.is_some();
            let capture = tick.is_multiple_of(5) && item.checkpoint_due();
            if !capture
                && !sample_scale
                && !due(item)
                && !lost
                && !unstable
                && !item.inflight
                && !crate::builds::due(item)
            {
                continue;
            }
            let w = self.clone();
            let sid = item.id.clone();
            let team = item.team.clone();
            tokio::spawn(async move {
                let Ok(_lock) = w.guard(&sid).try_lock() else {
                    return;
                };
                let Ok(mut s) = w.st.get(&team, &sid).await else {
                    return;
                };
                // 已迁走的会话不能再由原节点的过期扫描任务操作。
                if s.node != w.st.node {
                    return;
                }
                let result = if due(&s) && !s.inflight && !lost {
                    w.expire(&mut s, "timer").await
                } else if unstable || s.inflight || lost {
                    w.reconcile(&mut s, "reaper").await
                } else if capture && s.checkpoint_due() {
                    w.capture_point(&mut s, "timer").await
                } else if crate::builds::due(&s) {
                    // 本机压力探测每轮都可执行，优先让到期任务获得调度机会。
                    crate::builds::periodic(&w, &mut s).await
                } else if sample_scale && s.state == "running" {
                    w.observe_autoscaling(&mut s, tick.is_multiple_of(5)).await
                } else {
                    Ok(())
                };
                if let Err(e) = result {
                    tracing::warn!(sid, reason = e.reason, "sweep deferred")
                }
            });
        }
        if tick.is_multiple_of(3) {
            let mut samples = self.samples.lock().await;
            observe::sample(&self.st, self, &sessions, &mut samples).await?;
            drop(samples);
            observe::evaluate(&self.st).await?;
            if let Err(e) = crate::billing::evaluate(&self.st).await {
                tracing::warn!(reason = e.reason, "spending alert deferred");
            }
        }
        if tick.is_multiple_of(5) {
            crate::resources::reap(&self.st).await?;
            crate::prewarm::maintain(&self.st).await?;
            self.e.prune_seeds(&self.st).await?;
            self.reconcile_storage().await?;
            let stale:Vec<(String,String,String)>=sqlx::query_as(
                "SELECT team,id,kind FROM objects WHERE kind IN ('volume','snapshot') AND data->>'node'=$1 AND
                (data->>'status'='deleting' OR (kind='snapshot' AND (data->>'expiresAt')::float8<$2 AND data->>'status'='ready'))")
                .bind(&self.st.node).bind(now()).fetch_all(&self.st.db).await?;
            for (team, sid, kind) in stale {
                let j = Job::new(&team, &sid, &format!("delete_{kind}"), V::Null, "retention");
                if let Err(err) = self.storage_job(&j).await {
                    tracing::warn!(sid, reason = err.reason, "storage cleanup deferred");
                }
            }
        }
        if tick.is_multiple_of(30) {
            // 监控服务停机不能让本节点失去准入资格。
            let pool: Option<String> = sqlx::query_scalar(
                "SELECT p.id FROM nodes n JOIN pools p ON p.id=n.pool
                WHERE n.id=$1 AND p.checked<$2",
            )
            .bind(&self.st.node)
            .bind(now() - 45.)
            .fetch_optional(&self.st.db)
            .await?;
            if let Some(pool) = pool {
                crate::pools::check(&self.st, &pool).await?;
            }
        }
        if tick.is_multiple_of(60) {
            observe::maintenance(&self.st).await?;
        }
        Ok(())
    }
    async fn drain(&self) -> Result<()> {
        sqlx::query("UPDATE nodes SET heartbeat=0 WHERE id=$1 AND instance=$2")
            .bind(&self.st.node)
            .bind(&self.st.instance)
            .execute(&self.st.db)
            .await?;
        let mut failed = 0;
        for s in self.st.list(None, Some(&self.st.node)).await? {
            if s.state == "warm" {
                self.handle(&Job::new(&s.team, &s.id, "discard_warm", V::Null, "drain"))
                    .await?;
                continue;
            }
            if s.state == "running"
                && self
                    .handle(&Job::new(&s.team, &s.id, "pause", V::Null, "drain"))
                    .await
                    .is_err()
            {
                tracing::error!(sid = s.id, "drain failed");
                failed += 1;
            }
        }
        if failed > 0 {
            return Err(Fault::worker("存在未能落盘的运行实例，请检查节点日志"));
        }
        Ok(())
    }
}

async fn job(
    State(w): State<Arc<Worker>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<axum::response::Response> {
    let token = headers
        .get("x-opensandbox-worker")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if !equal(token, &signature(&w.st, &w.st.instance, "job", &body)) {
        return Err(Fault::denied());
    }
    let j: Job = serde_json::from_slice(&body)?;
    if !safe_id(&j.sid) || !safe_id(&j.team) {
        return Err(Fault::denied());
    }
    w.registered_pool().await?;
    // 客户断开连接不取消已经提交的变更，由持有锁的任务完成状态提交。
    let span = crate::trace::begin(&headers);
    let result = tokio::spawn(crate::trace::scope(span, async move {
        crate::trace::worker_response(w.handle(&j).await)
    }))
    .await
    .map_err(|_| Fault::worker("节点任务中断"))?;
    Ok(result)
}
async fn ready(State(w): State<Arc<Worker>>) -> Result<Json<V>> {
    let pool = w.registered_pool().await?;
    Ok(Json(
        json!({"status":"ready","namespace":w.st.ns,"node":w.st.node,"pool":pool}),
    ))
}
pub async fn shutdown() {
    let mut signal =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    tokio::select! {_=signal.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
}

pub async fn serve() -> anyhow::Result<()> {
    let st = Store::connect(true).await?;
    crate::distribution::start_io(&st).await?;
    tokio::task::spawn_blocking(crate::builds::image::bootstrap).await??;
    disk::xfs::check()?;
    if std::env::var_os("OPENSANDBOX_JUICEFS_ROOT").is_some() {
        disk::juice::check()?;
    }
    let mut e = Engine::new()?;
    let lease = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(e.root.join("node.lock"))?;
    lease.try_lock()?;
    // 仅持有节点租约的 Worker 启动。兼容未打包控制程序的旧节点和源码安装。
    if std::env::var("OPENSANDBOX_RUNSC_CONTROL").as_deref() != Ok("0")
        && let Err(err) = e.start_freezer()
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("gVisor 控制管道不可用，使用 runsc CLI");
    }
    let listener = TcpListener::bind((routes::bind_address()?, worker_port())).await?;
    let (pressure_tx, pressure) = tokio::sync::watch::channel(pressure::unknown("initializing"));
    let w = Arc::new(Worker {
        pressure,
        bridges: Default::default(),
        e,
        st,
        streams: Default::default(),
        pending_bytes: AtomicU64::new(0),
        storage: Mutex::default(),
        locks: (0..4096).map(|_| Mutex::new(())).collect(),
        slots: Arc::new(Semaphore::new(WORKER_IO_SLOTS)),
        samples: Mutex::new(HashMap::new()),
    });
    let mut owner = w.claim().await?;
    // 注册后可读取实际池策略。两种心跳共用快照，续租连接绝不等待采集或查询。
    tokio::spawn(pressure::monitor(w.st.clone(), pressure_tx));
    crate::distribution::start(&w.st).await?;
    w.recover().await?;
    let mut first = w.pressure.clone();
    let _ = tokio::time::timeout(Duration::from_secs(2), first.changed()).await;
    let pool: String = sqlx::query_scalar("SELECT pool FROM nodes WHERE id=$1")
        .bind(&w.st.node)
        .fetch_one(&mut owner)
        .await?;
    w.heartbeat(&mut owner).await?;
    crate::pools::check(&w.st, &pool).await?;
    // 分发不占用沙箱执行槽，独立循环避免大制品阻塞心跳与会话过期回收。
    if crate::builds::imports::enabled() {
        tokio::spawn(crate::builds::imports::consume(w.st.clone()));
    }
    let cache = w.st.clone();
    let distributor = tokio::spawn(async move {
        loop {
            if let Err(err) = crate::image_cache::reconcile(&cache).await {
                tracing::warn!(reason = err.reason, "image cache reconciliation deferred");
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    if crate::artifact::enabled()
        && let Some(age) = std::env::var("OPENSANDBOX_ARCHIVE_AFTER_SECONDS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
    {
        let archiver = w.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if let Err(e) = archiver.archive_idle(age).await {
                    tracing::warn!(reason = e.reason, "archive deferred");
                }
            }
        });
    }
    let protector = tokio::spawn(crate::pressure::run(w.clone()));
    let serve = w.clone();
    let reaper = tokio::spawn(async move {
        let mut i = 0_u64;
        loop {
            if let Err(e) = serve.sweep(i).await {
                tracing::warn!(reason = e.reason, "worker sweep error")
            }
            i += 1;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let app = Router::new()
        .route("/internal/job", post(job))
        .route("/internal/port", post(crate::service::accept))
        .route("/readyz", get(ready))
        .layer(DefaultBodyLimit::max(MAX_BODY * 2))
        .with_state(w.clone());
    let serving = mtls::serve(listener, app);
    // 如果持锁连接失效，立刻结束进程，不再写数据库、排空或接管沙箱。下一任只从持久意图恢复。
    tokio::select! {
        served=serving=>served?,
        result=w.supervise(&mut owner)=>return result
    }
    protector.abort();
    distributor.abort();
    reaper.abort();
    w.drain().await?;
    Ok(())
}
