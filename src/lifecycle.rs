use crate::{
    checkpoint::remote,
    disk,
    model::*,
    scheduler::{self, Change},
    worker::{Job, Worker},
};
use serde_json::{Value as V, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[path = "shallow.rs"]
mod shallow;
mod sleep;

pub fn elapsed(start: Instant) -> i32 {
    start.elapsed().as_millis().min(i32::MAX as u128) as i32
}
pub fn due(s: &Session) -> bool {
    let t = now();
    // 进入浅停后不重置 last。两个阈值从同一次活动算起，不会相加延迟深停。
    let idle = if !s.light_sleep && s.cfg.light_idle > 0 {
        s.cfg.light_idle
    } else {
        s.cfg.idle
    };
    (s.state == "warm" && t >= s.deadline)
        || (s.state == "running"
            && (t >= s.deadline || (s.cfg.auto_pause && t >= s.last + idle as f64)))
        || (matches!(&*s.state, "paused" | "failed" | "interrupted") && t >= s.expires)
}
impl Worker {
    pub async fn handle(&self, j: &Job) -> Result<V> {
        if matches!(
            &*j.op,
            "delete_snapshot" | "delete_volume" | "resize_volume" | "inspect_volume"
        ) {
            return self.storage_job(j).await;
        }
        // 仅由已签名的内部任务区分批量 Fork，普通快照请求体不能设置这个标记。
        let batch_fork = j.op == "batch_fork";
        let op = if batch_fork { "snapshot" } else { &j.op };
        let _foreground = crate::distribution::foreground(op);
        let queued = Instant::now();
        // 显式执行预算也覆盖排队。只取消尚未取锁的等待者，不能中止已投递的动作或锁内恢复。
        let lock = self.guard(&j.sid).lock();
        let _guard = if j.op == "call"
            && let Some(end) = j.args["_deadline"].as_f64()
        {
            let remaining = Duration::try_from_secs_f64(end - now()).unwrap_or_default();
            tokio::time::timeout(remaining, lock).await.map_err(|_| {
                crate::trace::stage("queue", elapsed(queued));
                Fault::new(504, "deadline", "请求排队超时")
            })?
        } else {
            lock.await
        };
        let queue_ms = elapsed(queued);
        let mut s = self.st.get(&j.team, &j.sid).await?;
        // 迁入的会话此时仍属于源端。仅允许持内部签名和未过期目标预留的指定操作。
        if j.admin && matches!(j.op.as_str(), "pressure_prepare" | "pressure_accept") {
            return self.receive_pressure(s, j).await;
        }
        if s.node != self.st.node {
            return Err(Fault::absent());
        }
        crate::trace::session(&s, &self.st.instance, queue_ms);
        let rid = j.rid.as_str();
        let args = &j.args;
        if j.admin && args["_revision"].as_i64().is_some_and(|r| r != s.revision) {
            return Err(Fault::conflict("控制命令版本已过期"));
        }
        // 运维中途恢复调度后，旧排空批次不能继续暂停尚未开始处理的实例。
        if j.admin
            && let Some(revision) = args["_nodeRevision"].as_i64()
        {
            let draining: bool =
                sqlx::query_scalar("SELECT mode='draining' AND revision=$2 FROM nodes WHERE id=$1")
                    .bind(&s.node)
                    .bind(revision)
                    .fetch_one(&self.st.db)
                    .await?;
            if !draining {
                return Err(Fault::conflict("排空策略已变化"));
            }
            // 异步命令、代码单元和终端作业在首次响应后仍可运行。批量排空只能暂停真正空闲的实例。
            if j.op == "pause" && s.state == "running" && self.sleep_blocked(&s, true).await? {
                return Ok(s.detail(true));
            }
        }
        // 预热任务从未签发租户令牌。清理请求迟到时必须再次确认，不能删除已交付的会话。
        if j.op == "discard_warm" {
            if s.cfg.warm.is_some() && s.state == "warm" {
                let action = if s
                    .cfg
                    .warm
                    .as_deref()
                    .is_some_and(|id| id.starts_with("pressure-"))
                {
                    "prewarm_pressure"
                } else {
                    "prewarm_discard"
                };
                self.kill(&mut s, action, rid).await?;
            }
            return Ok(V::Null);
        }
        if s.cfg.warm.is_some() && j.op != "start" {
            return Err(Fault::absent());
        }
        if j.admin && j.op == "checkpoint" && s.deadline > now() {
            self.capture_point(&mut s, rid).await?;
            return Ok(s.detail(true));
        }
        if j.admin && j.op == "pitr" && s.state == "paused" && s.expires > now() {
            let prior = s.generation;
            s.select_point(
                args["at"]
                    .as_f64()
                    .ok_or_else(|| Fault::bad("缺少恢复时间"))?,
            )?;
            if !s.points.iter().any(|p| p.generation == prior) {
                s.checkpoint_gc = Some(prior);
            }
            self.connect(&mut s, None, false, rid).await?;
            return Ok(s.detail(true));
        }
        if j.op == "reconcile" {
            self.reconcile(&mut s, rid).await?;
            return Ok(s.detail(true));
        }
        // 请求可能在删除意图提交前就已鉴权，排到实例锁后必须重新判定，禁止唤醒或投递输入。
        if s.state == "deleting" && !matches!(j.op.as_str(), "delete" | "inspect") {
            return Err(Fault::absent());
        }
        if j.op != "delete"
            && ((s.state == "running" && s.deadline <= now())
                || (matches!(&*s.state, "paused" | "failed" | "interrupted") && s.expires <= now()))
        {
            self.expire(&mut s, rid).await?;
            if s.state == "deleted" {
                return Err(Fault::absent());
            }
        }
        if s.cfg.trial && !matches!(j.op.as_str(), "start" | "delete" | "inspect") {
            return Err(Fault::conflict("临时构建实例不能操作"));
        }
        // 观察和已签发的交付请求不具备唤醒权限，另存快照也不能隐式解冻原进程。
        if s.light_sleep && matches!(op, "observe" | "commit_upload" | "s3_import" | "snapshot") {
            return Err(Fault::conflict("实例处于浅休眠，请先唤醒"));
        }
        // SDK 流的轮询与超时清理是观察动作，不能唤醒实例、续租或统计成用户调用。
        if j.op == "observe" {
            if args["op"] == "preview" {
                crate::port_grants::check(&self.st, &s, args).await?;
            }
            if s.state != "running" || s.inflight {
                return Err(Fault::conflict("实例未运行，观察已结束"));
            }
            let id = s.id.clone();
            let request = args.clone();
            let mut reply = Self::guest_result(self.io(move |e| e.rpc(&id, &request)).await?)?;
            crate::runtime_logs::capture(&self.st, &s, args, &reply, rid).await;
            if args["op"] == "code_poll" && reply["done"] == true {
                // 异步单元只有终帧代表执行结束。中间轮询不改变空闲时钟或用量。
                let action = if reply["failed"] == true {
                    "code_error"
                } else {
                    "code"
                };
                s.last = now();
                if action == "code" && s.cfg.renew_after_call > 0 {
                    s.deadline = s.deadline.max(s.last + s.cfg.renew_after_call as f64);
                }
                self.st
                    .save(
                        &mut s,
                        "running",
                        action,
                        rid,
                        reply["duration_ms"].as_i64().unwrap_or(0) as i32,
                    )
                    .await?;
            }
            // 暂停后立即恢复也不能把不同运行代次的目录快照拼成一条连续事件流。
            if args["op"] == "WatchSnapshot" {
                reply["generation"] = json!(s.generation)
            }
            return Ok(reply);
        }
        if j.op == "commit_upload" {
            let task = crate::filetools::claim_upload(&self.st, &s, args).await?;
            return self.call(&mut s, &task, rid).await;
        }
        if j.op == "s3_import" {
            let task = crate::s3::claim(&self.st, &s, args).await?;
            return self.call(&mut s, &task, rid).await;
        }
        if j.op == "call"
            && let Some(link) = args["_fileLink"].as_str()
        {
            crate::filetools::check_link(&self.st, &s, link).await?;
        }
        match op {
            "start" => self.start(&mut s, rid, queue_ms).await?,
            "pause" if args["mode"] == "light" => {
                if args.get("memory").is_some() || args.get("keepMemory").is_some() {
                    return Err(Fault::bad("浅休眠不接受快照内存选项"));
                }
                self.switch_light(&mut s, true, None, rid).await?;
            }
            "pause" => {
                s.disk_paused = !crate::storage::snapshot_memory(args)?;
                self.pause(&mut s, "pause", rid, false).await?;
            }
            "connect" => {
                self.connect(&mut s, args["timeout"].as_u64(), false, rid)
                    .await?
            }
            "call" => return self.call(&mut s, args, rid).await,
            "hotmount" => return self.hotmount(&mut s, j).await,
            "browser" => return self.browser(&mut s, j).await,
            "delete" => self.kill(&mut s, "delete", rid).await?,
            "resize" => self.resize(&mut s, args, rid).await?,
            "memory_sharing" if s.state == "running" => {
                let sid = s.id.clone();
                return self.io(move |_| crate::builds::seed::sample(&sid)).await;
            }
            "snapshot" => return self.capture(&mut s, args, rid, batch_fork).await,
            "renew" => {
                if s.state != "running" {
                    return Err(Fault::conflict("只能给运行中的实例续期"));
                }
                s.deadline = now() + int(&args["timeout"], 300, 1, 604800)? as f64;
                self.st.save(&mut s, "running", "renew", rid, 0).await?;
            }
            "native_counters"
                if s.state == "running" && s.cfg.network.get("transparent").is_some() =>
            {
                let sid = s.id.clone();
                return self.io(move |e| e.native_counters(&sid)).await;
            }
            "update" => {
                let old_native = s.cfg.network["transparent"].clone();
                if !matches!(&*s.state, "running" | "paused") {
                    return Err(Fault::conflict("当前状态不可修改"));
                }
                if let Some(rev) = args.get("expectedRevision") {
                    if rev.as_i64().is_none() {
                        return Err(Fault::bad("版本必须为整数"));
                    }
                    if rev.as_i64() != Some(s.revision) {
                        return Err(Fault::conflict("会话版本变化，请刷新"));
                    }
                }
                if args.get("metadata").is_some() {
                    s.cfg.meta = crate::catalog::metadata(&args["metadata"])?;
                }
                if args.get("name").is_some() {
                    s.cfg
                        .meta
                        .insert("name".into(), label(args, "name", 64)?.into());
                    if s.cfg.meta.len() > 16 {
                        return Err(Fault::bad("元数据超出上限"));
                    }
                }
                if let Some(b) = args["autoPause"].as_bool() {
                    s.cfg.auto_pause = b
                }
                if let Some(b) = args["autoResume"].as_bool() {
                    s.cfg.auto_wake = b
                }
                if let Some(v) = args["protectBackground"].as_bool() {
                    s.cfg.protect_background = v;
                }
                if let Some(v) = args.get("network") {
                    // 预览端口独立更新，不回写已脱敏的出网规则。
                    s.cfg.network["allowedPorts"] =
                        crate::catalog::network(v)?["allowedPorts"].take();
                }
                if let Some(net) = args.get("outbound") {
                    s.cfg.network = crate::outbound::configure(
                        if args["_allowProvider"] == true {
                            s.cfg
                                .meta
                                .get("fc.sandbox.identity.name")
                                .map(String::as_str)
                        } else {
                            None
                        },
                        &self.st,
                        &s.team,
                        &s.cfg.network,
                        net,
                        false,
                    )
                    .await?;
                }
                s.cfg.set_idle(args)?;
                s.cfg.renew_after_call = int(
                    &args["renewOnActivitySeconds"],
                    s.cfg.renew_after_call as i64,
                    0,
                    604800,
                )? as u64;
                if args.get("maxLifetimeSeconds").is_some() {
                    return Err(Fault::bad("不能改变已创建实例的绝对寿命"));
                }
                let current = s.state.clone();
                let native_changed = old_native != s.cfg.network["transparent"];
                if native_changed {
                    if current != "running" {
                        return Err(Fault::conflict("仅运行中可更新原生出口"));
                    }
                    let sid = s.id.clone();
                    let policy = s.cfg.network["transparent"].clone();
                    self.io(move |e| e.native_update(&sid, &policy)).await?;
                }
                // 实例锁内串行修改，两端无法共享事务，持久化失败时恢复旧的内核白名单。
                let action = if native_changed {
                    "native_policy_update"
                } else {
                    "update"
                };
                if let Err(error) = self.st.save(&mut s, &current, action, rid, 0).await {
                    if native_changed {
                        let sid = s.id.clone();
                        self.io(move |e| e.native_update(&sid, &old_native)).await?;
                    }
                    return Err(error);
                }
                if args.get("outbound").is_some()
                    && s.cfg.network["_lateProxy"] == true
                    && s.state == "running"
                    && !s.light_sleep
                {
                    self.bridges.ready(&self.e, &self.st, &s).await?;
                }
                if args.get("network").is_some() {
                    // 先提交新策略再摘掉连接，API 收到 EOF 后可记录确切撤权原因。
                    self.streams.close(&s.id, Some(&s.cfg.network)).await;
                }
            }
            "inspect" => (),
            _ => return Err(Fault::absent()),
        }
        let mut result = s.detail(j.admin);
        result["populated"] = json!(disk::populated(&s.id));
        if matches!(j.op.as_str(), "inspect" | "resize") {
            self.resource_status(&s, &mut result, j.op == "inspect")
                .await?;
        } else if s.state == "running" {
            result["actual"] = json!(self.usage(&s.id).await?);
        }
        Ok(result)
    }

    async fn restore_branch(&self, copy: Session, uid: &str) -> Result<()> {
        let mut hold = self.storage.lock().await;
        let obj = self.st.item(&copy.team, "snapshot", uid).await?;
        let source = self.e.named(uid);
        let memory = obj["memory"] != false;
        // 快照 ID 在节点上唯一。只合并仍在恢复的分支，不跨批次保留明文或跳过校验。
        hold.retain(|_, batch| batch.strong_count() != 0);
        let pin = if let Some(batch) = hold.get(uid).and_then(|w| w.upgrade()) {
            Some(batch)
        } else {
            let prefix = format!("snapshots/{uid}");
            let dir = source.clone();
            let hashes = obj["_hashes"].clone();
            let batch = self
                .io(move |e| {
                    remote::fetch(&prefix, &dir, &hashes)?;
                    Ok(
                        remote::RestoreBatch::pin(&dir, &e.root.join("restoring"), memory)
                            .map(Arc::new),
                    )
                })
                .await?;
            if let Some(batch) = &batch {
                hold.insert(uid.to_owned(), Arc::downgrade(batch));
            }
            batch
        };
        // 不支持硬链接和旧格式仍持有存储锁至恢复结束，不能被并发回收。
        if pin.is_some() {
            drop(hold);
        }
        self.io(move |e| {
            let origin = obj["source"].as_str().unwrap_or("");
            let generation = obj["generation"].as_u64().unwrap_or(0);
            if memory && let Some(batch) = &pin {
                let point = crate::checkpoint::Checkpoint {
                    origin,
                    generation,
                    image: &copy.cfg.image,
                };
                let work = e.work(&copy.id);
                disk::xfs::create(&work, copy.cfg.shape.disk)?;
                let state = if obj["_batchFork"] == true {
                    batch.load_fork(&point, &work)?
                } else {
                    batch.load(&point, &work)?
                };
                return e.restore_state(&copy, state);
            }
            e.restore_named(
                &copy,
                pin.as_ref().map_or(source.as_path(), |p| p.files.path()),
                origin,
                generation,
                memory,
            )
        })
        .await
    }

    async fn start(&self, s: &mut Session, rid: &str, queue_ms: i32) -> Result<()> {
        if s.state != "starting" {
            return Err(Fault::conflict("启动操作已处理"));
        }
        if self.cancel_start(s, rid).await? {
            return Err(Fault::conflict("已取消创建"));
        }
        // 心跳与派发之间可能丢失运行时。尚未创建的实例没有客体可清理，直接归还预留。
        if s.startup["layer"] != "warm" && !self.e.runtime_available() {
            self.tombstone(s, "runtime_unavailable", rid).await?;
            return Err(Fault::isolation());
        }
        let start = Instant::now();
        let attempt: Result<()> = async {
            let cfg = s.cfg.clone();
            let team=s.team.clone();
            let record = crate::distribution::launch(&team, &cfg.image);
            self.io(move |_| crate::builds::image::resolve(&cfg,&team)).await?;
            // 就绪记录只供调度排序；启动前再校验本地内容，缺失副本按签名清单获取。
            if let Some(a) = &s.cfg.artifact {
                let hit = crate::oci::ensure_local(&self.st, &s.team, a.digest()).await?;
                s.startup["imageCache"] = json!(if hit { "hit" } else { "pull" });
            }
            if s.cfg.trial && !crate::builds::image::remote() {
                // 离线部署不能跨节点拉取。试跑后立即登记新摘要，避免首次启动等下一次心跳。
                sqlx::query("UPDATE nodes SET health=jsonb_set(health, '{placement}', $1) WHERE id=$2 AND instance=$3")
                    .bind(&crate::placement::health(&self.e.image))
                    .bind(&self.st.node).bind(&self.st.instance).execute(&self.st.db).await?;
            }
            // 同一单调时钟按边界取差，毫秒取整后各阶段之和仍等于执行端总耗时。
            let image = elapsed(start);
            self.mount_volumes(s).await?;
            let mounts = elapsed(start);
            let mut copy = s.clone();
            copy.cfg.env = crate::catalog::open_env(&self.st, &s.cfg)?;
            let environment = elapsed(start);
            if s.startup["layer"] == "warm" {
                self.io(move |e| {
                    e.ready(&copy.id)?;
                    e.initialize(&copy)
                })
                .await
            } else if let Some(ref uid) = s.cfg.source {
                self.restore_branch(copy, uid).await
            } else {
                self.io(move |e| e.start(&copy)).await
            }?;
            let total = elapsed(start);
            record(total);
            // 只保存固定阶段的数字。取锁先于启动，预热准备也独立计时。
            s.startup["queueMs"] = json!(queue_ms);
            s.startup["workerMs"] = json!(total);
            s.startup["stagesMs"] = json!({
                "image": image, "mounts": mounts - image,
                "environment": environment - mounts, "runtime": total - environment,
            });
            Ok(())
        }
        .await;
        if let Err(err) = attempt {
            if self.cancel_start(s, rid).await? {
                return Err(Fault::conflict("已取消创建"));
            }
            if s.cfg.warm.is_some() || s.startup["layer"] == "warm" {
                self.kill(s, "prewarm_failed", rid).await?;
            } else if s.cfg.source.is_some() {
                // 还原失败的分支没有可交付状态。删除半成品并释放名额，原快照按自身保留期管理。
                self.kill(s, "snapshot_restore_failed", rid).await?;
            } else if err.code == 409 && !s.cfg.mounts.is_empty() && !s.cfg.trial {
                // 子路径校验在执行节点完成。挂载失败时尚未启动用户进程，不能让无主会话继续占用卷。
                self.kill(s, "mount_refused", rid).await?;
            } else if s.cfg.trial {
                self.kill(s, "build_failed", rid).await?;
            } else {
                self.fail(s, "start_failed", rid).await?;
            }
            return Err(err);
        }
        if s.cfg.warm.is_some() {
            s.startup["seed"] = self.e.seed_status(&s.id);
            s.last = now();
            s.deadline = s.last + s.cfg.timeout as f64;
            return self
                .st
                .save(s, "warm", "prewarm_ready", rid, elapsed(start))
                .await;
        }
        if !s.cfg.trial && !s.cfg.hooks.periodic.is_empty() {
            s.next_periodic = now() + s.cfg.hooks.interval as f64;
        }
        self.running(s, "create", rid, None, start).await
    }

    async fn running(
        &self,
        s: &mut Session,
        action: &str,
        rid: &str,
        timeout: Option<u64>,
        start: Instant,
    ) -> Result<()> {
        if s.lifetime_ended() {
            self.kill(s, "lifetime_end", rid).await?;
            return Err(Fault::conflict("已达实例最大寿命"));
        }
        // 与取消请求锁同一行。事务提交就绪后客户端不能再把这次创建当作可取消。
        let mut tx = self.st.db.begin().await?;
        if s.state == "starting"
            && sqlx::query_scalar::<_, bool>(
                "SELECT cancel_requested FROM sessions WHERE id=$1 FOR UPDATE",
            )
            .bind(&s.id)
            .fetch_one(&mut *tx)
            .await?
        {
            tx.rollback().await?;
            self.kill(s, "create_cancelled", rid).await?;
            return Err(Fault::conflict("已取消创建"));
        }
        let retained = s.points.iter().any(|p| p.generation == s.generation);
        if !retained && !s.checkpoint_hashes.is_null() {
            s.checkpoint_gc = Some(s.generation);
        }
        s.checkpoint_hashes = V::Null;
        s.generation = s.generation.max(s.generation_floor) + 1;
        crate::trace::running(s.generation, action, elapsed(start));
        s.disk_paused = false;
        s.light_sleep = false;
        // 后台检查点与分叉快照都只临时暂停源实例，恢复耗时不能延长租约。
        if !matches!(
            action,
            "checkpoint_resume" | "snapshot_resume" | "pressure_resume"
        ) {
            s.last = now();
            s.deadline = s.last + timeout.unwrap_or(s.cfg.timeout) as f64;
        }
        s.generation_floor = 0;
        s.expires = 0.;
        s.size = 0;
        crate::store::Store::transition(&mut tx, s, "running", action, rid, elapsed(start)).await?;
        tx.commit().await?;
        self.bridges.ensure(&self.e, &self.st, s);
        // 先提交新一代 running 再清理旧快照，避免重启重放已经过期的数据。
        let snap = self.e.snapshot(&s.id);
        if self.collect_checkpoint(s).await.is_err() {
            tracing::warn!(sid = s.id, "旧代检查点清理失败");
        }
        if snap.is_dir() {
            let _ = self.io(move |_| disk::remove(&snap)).await;
        }
        Ok(())
    }

    async fn fail(&self, s: &mut Session, action: &str, rid: &str) -> Result<()> {
        let id = s.id.clone();
        self.io(move |e| e.delete(&id)).await?;
        s.inflight = false;
        s.expires = now() + s.cfg.retention as f64;
        s.light_sleep = false;
        self.st.save(s, "failed", action, rid, 0).await
    }

    // 旧代号随 running 事务提交。清理中断时，下次暂停或删除仍能幂等重试。
    pub(crate) async fn collect_checkpoint(&self, s: &mut Session) -> Result<()> {
        if let Some(generation) = s.checkpoint_gc {
            let prefix = format!("checkpoints/{}/{generation}", s.id);
            self.io(move |_| remote::remove(&prefix)).await?;
            s.checkpoint_gc = None;
        }
        Ok(())
    }

    async fn persist_checkpoint(&self, s: &mut Session) -> Result<()> {
        let prefix = remote::prefix(s);
        let dir = self.e.snapshot(&s.id);
        let memory = !s.disk_paused;
        s.checkpoint_hashes = self
            .io(move |_| remote::upload(&prefix, &dir, memory))
            .await?;
        Ok(())
    }

    pub(crate) async fn pause(
        &self,
        s: &mut Session,
        action: &str,
        rid: &str,
        copying: bool,
    ) -> Result<()> {
        if s.state != "running" || s.inflight {
            return Err(Fault::conflict("只有运行中的空闲实例可以暂停"));
        }
        self.collect_checkpoint(s).await?;
        let start = Instant::now();
        self.bridges.stop(&s.id);
        let stats = self.usage(&s.id).await?;
        // 完整捕获发布前，runsc 原始制品和密封副本会短暂共存。
        let memory = if s.disk_paused {
            0
        } else {
            stats.memory_bytes * 2
        };
        let _space = self.reserve_space(memory + stats.disk_bytes + CAPTURE_OVERHEAD)?;
        // 快照只保存应用状态。外部连接和宿主管道不得进入检查点。
        self.streams.close(&s.id, None).await;
        s.captured = Some(stats);
        self.st
            .save(s, "pausing", "checkpoint_begin", rid, 0)
            .await?;
        let copy = s.clone();
        match self.io(move |e| e.checkpoint(&copy)).await {
            Ok(bytes) => s.size = bytes,
            Err(e) => {
                self.reconcile(s, rid).await?;
                return Err(e);
            }
        }
        self.persist_checkpoint(s).await?;
        s.light_sleep = false;
        s.expires = now() + s.cfg.retention as f64;
        self.st
            .save(
                s,
                if copying { "copying" } else { "paused" },
                action,
                rid,
                elapsed(start),
            )
            .await
    }

    pub(crate) async fn connect(
        &self,
        s: &mut Session,
        timeout: Option<u64>,
        auto: bool,
        rid: &str,
    ) -> Result<()> {
        if s.inflight {
            return Err(Fault::conflict("上次执行结果待核对，请勿重复提交"));
        }
        if s.state == "running" {
            if s.light_sleep {
                if auto && !s.cfg.auto_wake {
                    return Err(Fault::conflict("请显式连接以唤醒实例"));
                }
                let renew = (!auto).then_some(timeout.unwrap_or(s.cfg.timeout));
                return self.switch_light(s, false, renew, rid).await;
            }
            if !auto {
                s.last = now();
                s.deadline = s
                    .deadline
                    .max(s.last + timeout.unwrap_or(s.cfg.timeout) as f64);
                self.st.save(s, "running", "connect", rid, 0).await?;
            }
            return Ok(());
        }
        if auto && s.disk_paused {
            return Err(Fault::conflict("只盘暂停后需显式连接以冷启动"));
        }
        if s.state != "paused" || (auto && !s.cfg.auto_wake) {
            return Err(Fault::conflict("实例未运行或未启用自动唤醒"));
        }
        let start = Instant::now();
        scheduler::change(&self.st, s, Change::Wake, s.cfg.shape, rid).await?;
        self.restore(s, if auto { "wake" } else { "resume" }, rid, timeout, start)
            .await
    }

    pub(crate) async fn restore(
        &self,
        s: &mut Session,
        action: &str,
        rid: &str,
        timeout: Option<u64>,
        start: Instant,
    ) -> Result<()> {
        let mut copy = s.clone();
        let attempt = async {
            copy.cfg.env = crate::catalog::open_env(&self.st, &s.cfg)?;
            self.mount_volumes(s).await?;
            self.io(move |e| {
                crate::builds::image::resolve(&copy.cfg, &copy.team)?;
                let dir = e.snapshot(&copy.id);
                remote::fetch(&remote::prefix(&copy), &dir, &copy.checkpoint_hashes)?;
                e.restore(&copy, &dir, &copy.id, copy.generation)
            })
            .await
        }
        .await;
        if let Err(err) = attempt {
            // 数据损坏、缺少卷或版本不匹配一律保留恢复点，不用空白实例替换。
            let id = s.id.clone();
            self.io(move |e| e.delete(&id)).await?;
            self.st
                .save(s, "paused", "restore_failed", rid, elapsed(start))
                .await?;
            return Err(err);
        }
        self.running(s, action, rid, timeout, start).await
    }

    pub(crate) async fn call(&self, s: &mut Session, args: &V, rid: &str) -> Result<V> {
        // 鉴权到投递之间可能发生暂停，在持有实例锁时再次阻止无权的自动唤醒。
        if args["_runningOnly"] == true && (s.state != "running" || s.light_sleep) {
            return Err(Fault::conflict("仅能访问运行中的沙箱"));
        }
        // 所有预览通道在真正唤醒前使用同一份最新策略，禁用端口的请求不消耗算力。
        if args["op"] == "preview"
            && !s.cfg.network["allowedPorts"]
                .as_array()
                .is_some_and(|a| a.contains(&args["port"]))
        {
            return Err(Fault::new(403, "port_denied", "请在实例设置中授权该端口"));
        }
        // 请求可能在实例锁前等到过期，此时不能触发恢复。恢复本身也会消耗下方的执行预算。
        if args["_deadline"].as_f64().is_some_and(|t| t - now() < 0.05) {
            return Err(Fault::new(504, "deadline", "请求排队超时"));
        }
        self.connect(s, None, true, rid).await?;
        let start = Instant::now();
        let id = s.id.clone();
        let mut request = args.clone();
        if let Some(deadline) = request["_deadline"].as_f64() {
            let remaining = deadline - now();
            if remaining < 0.05 {
                return Err(Fault::new(504, "deadline", "请求排队或唤醒超时"));
            }
            request["seconds"] = json!(remaining.min(request["seconds"].as_f64().unwrap_or(15.)));
        }
        let op = request["op"].as_str().unwrap_or("unknown").to_owned();
        if matches!(op.as_str(), "command" | "spawn" | "RunFile") {
            let mut env = json!(crate::catalog::open_env(&self.st, &s.cfg)?);
            if s.cfg.network["_lateProxy"] == true {
                self.bridges.ready(&self.e, &self.st, s).await?;
                // 不改已有进程的环境，实例和单次命令的显式配置仍优先。
                for entry in crate::engine::PROXY_ENV {
                    let (key, value) = entry.split_once('=').unwrap();
                    if env.get(key).is_none() {
                        env[key] = json!(value);
                    }
                }
            }
            request["env"] = merge(env, request["env"].take());
        }
        // 写意图先于向 guest 投递。异常退出后不能自动重试任意代码或回滚已发生的副作用。
        s.inflight = true;
        s.invocation = Some(rid.to_owned());
        self.st.save(s, "running", "", rid, 0).await?;
        // 单独记录 Guest 往返时间，避免把持久化写意图和代理准备算作命令执行。
        let sent = Instant::now();
        crate::trace::stage("prepare", elapsed(start));
        let result = self.io(move |e| e.rpc(&id, &request)).await;
        crate::trace::stage("guestRpc", elapsed(sent));
        let commit = Instant::now();
        let reply = match result {
            Ok(value) => value,
            Err(e) => {
                crate::trace::stage("execute", elapsed(start));
                self.uncertain(s, rid).await?;
                return Err(e);
            }
        };
        s.invocation = None;
        s.calls += 1;
        s.last = now();
        s.inflight = false;
        let error = reply["error"].as_u64();
        let failed = error.is_some()
            || reply["exitCode"].as_i64().unwrap_or_default() != 0
            || reply["events"]
                .as_array()
                .is_some_and(|a| a.iter().any(|ev| ev["type"] == "error"));
        crate::trace::executed(elapsed(start), failed, &reply);
        // 仅明确成功的业务调用续期。观察、日志轮询和失败重试均不能无限计费。
        if !failed
            && !(op == "code" && reply["context_id"].is_string())
            && s.cfg.renew_after_call > 0
        {
            s.deadline = s.deadline.max(s.last + s.cfg.renew_after_call as f64);
        }
        let event = if failed {
            format!("{op}_error")
        } else if op == "code" && reply["context_id"].is_string() {
            "code_start".to_string()
        } else {
            op
        };
        self.st
            .save(s, "running", &event, rid, elapsed(start))
            .await?;
        crate::trace::stage("commit", elapsed(commit));
        crate::runtime_logs::capture(&self.st, s, args, &reply, rid).await;
        // 多副本并发订阅时复用刚刚确认的 PID 和终端类型，日志正文仍由原客体逐次读取。
        if event == "spawn"
            && let Some(pid) = reply["pid"].as_i64()
        {
            let key = crate::e2b::process_key(&self.st, s, pid);
            let _ = redis::cmd("SET")
                .arg(&key)
                .arg(!args["pty"].is_null())
                .arg("EX")
                .arg(10)
                .query_async::<()>(&mut self.st.redis.clone())
                .await;
        }
        Self::guest_result(reply)
    }
    // 只读轮询和交互命令使用相同的客体错误映射，避免把进程失效误报为成功。
    pub(crate) fn guest_result(reply: V) -> Result<V> {
        if let Some(code) = reply["error"].as_u64() {
            let code = match code {
                400 | 403 | 404 | 409 | 413 | 429 | 502 | 504 | 507 => code as u16,
                _ => 502,
            };
            return Err(Fault::new(
                code,
                "guest",
                match code {
                    404 => "文件、进程或执行上下文不存在",
                    409 => "目标已存在、文件版本有变化或输入已关闭",
                    403 => "客体拒绝访问该路径",
                    413 => "内容超过上限",
                    507 => "工作盘空间不足",
                    502 => "沙箱内服务不可用",
                    _ => "客体操作失败",
                },
            ));
        }
        Ok(reply)
    }

    pub(crate) async fn tombstone(&self, s: &mut Session, action: &str, rid: &str) -> Result<()> {
        self.bridges.stop(&s.id);
        // 墓碑只保留计量和关联信息，不保留命令、凭据、挂载、元数据和变量。
        s.cfg.title.clear();
        s.cfg.env_owner.clear();
        s.cfg.artifact = None;
        // 模板的冷热耗时按版本从会话统计。墓碑只保留已交付实例的类别和毫秒数，
        // 不保留预热时间、命中原因等启动明细，也不把试构建和未分配的预热计入。
        s.startup = match (s.startup["layer"].as_str(), s.startup["workerMs"].as_u64()) {
            (Some(layer @ ("image" | "warm")), Some(ms))
                if !s.cfg.trial && s.cfg.warm.is_none() =>
            {
                json!({"layer": layer, "workerMs": ms})
            }
            _ => V::Null,
        };
        s.invocation = None;
        s.last_resize = None;
        s.light_sleep = false;
        s.cfg.env.clear();
        s.cfg.meta.clear();
        s.cfg.mounts.clear();
        s.cfg.hooks = Default::default();
        s.cfg.start.clear();
        s.cfg.ready.clear();
        s.cfg.network = V::Null;
        s.size = 0;
        s.resizing = None;
        s.inflight = false;
        s.expires = now() + 86400.;
        self.st.save(s, "deleted", action, rid, 0).await
    }

    pub async fn expire(&self, s: &mut Session, rid: &str) -> Result<()> {
        if s.lifetime_ended() {
            self.kill(s, "lifetime_end", rid).await
        } else if s.state == "warm" && s.deadline <= now() {
            self.kill(s, "prewarm_expired", rid).await
        } else if matches!(&*s.state, "failed" | "paused" | "interrupted") && now() >= s.expires {
            self.kill(s, "expired", rid).await
        } else if s.state == "running" && s.cfg.auto_pause {
            // 活动只更新空闲起点，不延长租期。后台探测与历史查询均可能跨过硬截止。
            if !s.light_sleep && now() < s.deadline {
                if self.sleep_blocked(s, s.cfg.protect_background).await? && now() < s.deadline {
                    s.last = now();
                    return self.st.save(s, "running", "", rid, 0).await;
                }
                let deep = s.deadline.min(s.last + s.cfg.idle as f64);
                if s.cfg.light_idle > 0 && now() < deep {
                    let defer = self.defer_light(s).await?;
                    if now() < deep {
                        if defer {
                            return Ok(());
                        }
                        return self.switch_light(s, true, None, rid).await;
                    }
                }
            }
            self.pause(
                s,
                if now() >= s.deadline {
                    "lease_pause"
                } else {
                    "idle"
                },
                rid,
                false,
            )
            .await
        } else if s.state == "running" && now() >= s.deadline {
            self.kill(s, "lease_end", rid).await
        } else {
            Ok(())
        }
    }

    async fn capture_interrupted(&self, s: &mut Session, rid: &str) -> Result<()> {
        if s.state == "interrupted" {
            return Ok(());
        }
        let reason = "capture_interrupted";
        s.expires = now() + s.cfg.retention as f64;
        self.st.save(s, "interrupted", reason, rid, 0).await?;
        crate::observe::incident(
            &self.st,
            &s.team,
            &s.id,
            reason,
            "critical",
            "快照写入中断，已保留现场。请人工核对执行节点后重试发布或释放",
            rid,
        )
        .await
    }

    async fn uncertain(&self, s: &mut Session, rid: &str) -> Result<()> {
        // 失去响应不能认定命令未执行，更不能重放。保留活实例与原盘，事件里关联原始请求。
        let id = s.id.clone();
        let alive = disk::populated(&id) && self.io(move |e| e.ready(&id)).await.is_ok();
        let request = s.invocation.take().unwrap_or_else(|| rid.into());
        s.inflight = false;
        s.last = now();
        if !alive {
            s.expires = now() + s.cfg.retention as f64;
        }
        self.st
            .save(
                s,
                if alive { "running" } else { "interrupted" },
                "outcome_unknown",
                &request,
                0,
            )
            .await?;
        crate::observe::incident(
            &self.st,
            &s.team,
            &s.id,
            "outcome_unknown",
            "warning",
            "工具回包中断，已保留现场，请核对执行结果，勿直接重试",
            &request,
        )
        .await
    }
    async fn cancel_start(&self, s: &mut Session, rid: &str) -> Result<bool> {
        if s.state == "starting"
            && sqlx::query_scalar::<_, bool>("SELECT cancel_requested FROM sessions WHERE id=$1")
                .bind(&s.id)
                .fetch_one(&self.st.db)
                .await?
        {
            self.kill(s, "create_cancelled", rid).await?;
            return Ok(true);
        }
        Ok(false)
    }
    pub async fn reconcile(&self, s: &mut Session, rid: &str) -> Result<()> {
        if self.cancel_start(s, rid).await? {
            return Ok(());
        }
        let id = s.id.clone();
        let bundle = self.e.bundle(&id);
        let snap = self.e.snapshot(&id);
        let live = disk::populated(&id);
        if s.cfg.warm.is_some() || (s.state == "starting" && s.startup["layer"] == "warm") {
            // 重启时绝不把未完成的预热交接当作可再次领取的干净环境。
            return self.kill(s, "prewarm_interrupted", rid).await;
        }
        if s.state == "deleting" {
            return self.kill(s, "delete", rid).await;
        }
        if s.inflight {
            return self.uncertain(s, rid).await;
        }
        if matches!(s.state.as_str(), "paused" | "resuming" | "copying")
            && !s.checkpoint_hashes.is_null()
            && !snap.join("manifest").is_file()
        {
            let copy = s.clone();
            self.io(move |e| {
                remote::fetch(
                    &remote::prefix(&copy),
                    &e.snapshot(&copy.id),
                    &copy.checkpoint_hashes,
                )
            })
            .await?;
        }
        // 已提交的暂停不需要重新发布。真正唤醒时仍会完整验证清单和密封数据。
        if s.state == "paused" && !live && snap.join("manifest").is_file() {
            return Ok(());
        }
        let captured = bundle.join("captured");
        // 重启时先按持久状态对齐运行时，不向已冻结的客体发送健康探测。
        if live && s.state == "running" {
            if s.light_sleep {
                return self.apply_light(&s.id, true).await;
            }
            let sid = s.id.clone();
            self.io(move |e| e.unfreeze(&sid)).await?;
        }
        if s.state == "pausing" && captured.is_dir() && !snap.exists() {
            let copy = s.clone();
            match self.io(move |e| e.publish(&copy)).await {
                Ok(bytes) => {
                    s.size = bytes;
                    self.persist_checkpoint(s).await?;
                    s.light_sleep = false;
                    s.expires = now() + s.cfg.retention as f64;
                    return self.st.save(s, "paused", "recover_paused", rid, 0).await;
                }
                Err(err) => return Err(err),
            }
        }
        if live && s.light_sleep && s.state == "pausing" && !snap.exists() && !captured.exists() {
            // 从浅休眠转为检查点失败，原进程仍在时保留原冻结状态，下一次可重试。
            self.apply_light(&s.id, true).await?;
            disk::remove(&bundle.join("pending"))?;
            s.disk_paused = false;
            return self.st.save(s, "running", "recover_light", rid, 0).await;
        }
        if s.state == "interrupted" {
            if live
                && !bundle.join("pending").exists()
                && self.io(move |e| e.ready(&id)).await.is_ok()
            {
                return self.st.save(s, "running", "recover_live", rid, 0).await;
            }
            return Ok(());
        }
        if s.state == "resizing" && live {
            let target = s.resizing.ok_or_else(|| Fault::worker("变配意图缺失"))?;
            let old = s.cfg.shape;
            let final_shape = self
                .io(move |e| match e.resize(&id, target) {
                    Ok(v) => Ok(v.shape),
                    Err(e1) if e1.code == 409 => Ok(e.resize(&id, old)?.shape),
                    Err(e) => Err(e),
                })
                .await?;
            s.cfg.shape = final_shape;
            s.resizing = None;
            let applied = s
                .last_resize
                .as_ref()
                .is_some_and(|r| r.target == final_shape);
            s.finish_resize(if applied { "recovered" } else { "rolled_back" }, None);
            return self.st.save(s, "running", "resize_recovered", rid, 0).await;
        }
        if live
            && (s.state == "copying" || (s.state == "pausing" && s.disk_paused && !snap.exists()))
        {
            // 只盘另存或暂停时中断，未发布前继续使用原进程。命名制品由存储对账回收。
            self.io(move |e| e.unfreeze(&id)).await?;
            disk::remove(&bundle.join("pending"))?;
            s.disk_paused = false;
            return self.st.save(s, "running", "recover_live", rid, 0).await;
        }
        if matches!(&*s.state, "pausing" | "paused" | "resuming" | "copying")
            && snap.join("manifest").is_file()
        {
            let copy = s.clone();
            let checked = self
                .io(move |_| {
                    crate::checkpoint::Checkpoint::of(&copy).load(
                        &snap,
                        !copy.disk_paused,
                        None,
                        None,
                    )
                })
                .await;
            // 旧代快照尚未清除又发生下一次暂停时，先确认新进程，不能仅凭文件存在删除新一代。
            if checked.is_err() && live && s.state == "pausing" {
                if s.light_sleep {
                    self.apply_light(&s.id, true).await?;
                } else {
                    self.io(move |e| {
                        e.unfreeze(&id)?;
                        e.ready(&id)
                    })
                    .await?;
                }
                s.disk_paused = false;
                return self.st.save(s, "running", "recover_live", rid, 0).await;
            }
            s.size = checked?;
            if s.checkpoint_hashes.is_null() {
                self.persist_checkpoint(s).await?;
            }
            s.light_sleep = false;
            disk::remove(&captured)?;
            self.io(move |e| e.delete(&id)).await?;
            if s.expires == 0. {
                s.expires = now() + s.cfg.retention as f64
            }
            return self.st.save(s, "paused", "recover_paused", rid, 0).await;
        }
        if s.state == "pausing" && bundle.join("pending").exists() {
            // runsc 可能已停止客体却尚未原子发布。此时未完成的镜像与原盘是仅存证据。
            if live && self.io(move |e| e.ready(&id)).await.is_ok() {
                return self.st.save(s, "running", "recover_live", rid, 0).await;
            }
            return self.capture_interrupted(s, rid).await;
        }
        if s.state == "starting" && s.cfg.trial {
            return self.kill(s, "build_interrupted", rid).await;
        }
        if s.state == "starting"
            && (!s.cfg.hooks.init.is_empty() || !s.cfg.start.is_empty() || !s.cfg.ready.is_empty())
        {
            return self.fail(s, "init_interrupted", rid).await;
        }
        if matches!(&*s.state, "running" | "pausing" | "starting") && live {
            if self.io(move |e| e.ready(&id)).await.is_err() {
                return self.fail(s, "recovery_failed", rid).await;
            }
            if s.state == "starting" {
                return self
                    .running(s, "recover_start", rid, None, Instant::now())
                    .await;
            }
            return self.st.save(s, "running", "recover_live", rid, 0).await;
        }
        if s.state != "failed" {
            self.fail(s, "worker_lost", rid).await?;
        }
        Ok(())
    }
}
