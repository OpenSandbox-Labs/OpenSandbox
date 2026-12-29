//! 源端先预留、再完整暂停。只有目标 Worker 可以在持有本地实例锁时提交路由并恢复。
use super::*;
use crate::{
    artifact,
    checkpoint::remote,
    scheduler,
    worker::{Endpoint, Job},
};
use serde_json::json;

pub(super) struct Destination {
    pub(super) node: String,
    instance: String,
    revision: i64,
    port: i32,
}

fn stale() -> Fault {
    Fault::conflict("迁移预留、节点或会话版本已变化")
}
fn incomplete() -> Fault {
    Fault::worker("目标节点无法校验共享制品")
}

impl Worker {
    pub(super) async fn reserve_destination(
        &self,
        s: &Session,
        reading: &Reading,
        rid: &str,
    ) -> Result<Option<Destination>> {
        let (Some(host), Some(domain), Some(profile)) = (
            reading.sample["hostId"].as_str().filter(|v| !v.is_empty()),
            reading.domain.as_deref(),
            profile(),
        ) else {
            return Ok(None);
        };
        if !artifact::enabled() || !crate::builds::image::remote() {
            return Ok(None);
        }
        // 缺少硬件身份证明时不能用进程名或 IP 代替。同池且同恢复域只是粗筛，最终仍须按租户带锁准入。
        let targets: Vec<(String,String,i64,i32)> = sqlx::query_as(
            "SELECT id,instance,revision,port FROM nodes WHERE pool=$1 AND id<>$2 AND mode='ready' AND heartbeat>$3
               AND health->>'recoveryDomain'=$4 AND health->>'restoreProfile'=$5
               AND health#>>'{memoryPressure,stage}'='normal' AND health#>>'{memoryPressure,hostId}'<>$6
             ORDER BY (health->'placement'->'images') ? $7 DESC,
                (health#>>'{memoryPressure,availableBytes}')::bigint DESC,id")
            .bind(&reading.pool).bind(&self.st.node).bind(now()-15.).bind(domain).bind(profile)
            .bind(host).bind(&s.cfg.image).fetch_all(&self.st.db).await?;
        for (node, instance, revision, port) in targets {
            let mut tx = self.st.db.begin().await?;
            if let Err(err) = scheduler::reserve_migration(&mut tx, s, &node, domain).await {
                if matches!(err.code, 409 | 429 | 503) {
                    continue;
                }
                return Err(err);
            }
            let size = scheduler::migration_shape(s);
            let changed=sqlx::query(
                "INSERT INTO pressure_reservations(sid,rid,source,target,cpu,memory_mb,disk_mb,expires)
                 SELECT $1,$2,$3,$4,$5,$6,$7,extract(epoch FROM clock_timestamp())+180
                 FROM nodes n JOIN sessions s ON s.id=$1 AND s.node=$3 AND s.revision=$8 AND NOT s.cancel_requested
                 WHERE n.id=$4 AND n.revision=$9 AND n.instance=$10 AND n.health#>>'{memoryPressure,hostId}'<>$11
                 ON CONFLICT(sid) DO UPDATE SET rid=excluded.rid,source=excluded.source,target=excluded.target,
                    cpu=excluded.cpu,memory_mb=excluded.memory_mb,disk_mb=excluded.disk_mb,expires=excluded.expires
                 WHERE pressure_reservations.expires<=extract(epoch FROM clock_timestamp())")
                .bind(&s.id).bind(rid).bind(&self.st.node).bind(&node).bind(size.cpu).bind(size.memory)
                .bind(size.disk).bind(s.revision).bind(revision).bind(&instance).bind(host)
                .execute(&mut *tx).await?;
            if changed.rows_affected() != 1 {
                return Err(stale());
            }
            tx.commit().await?;
            return Ok(Some(Destination {
                node,
                instance,
                revision,
                port,
            }));
        }
        Ok(None)
    }

    pub(super) async fn prepare_transfer(
        &self,
        s: &Session,
        reading: &Reading,
        rid: &str,
        target: &Destination,
    ) -> Result<Job> {
        let endpoint = Endpoint::registered(&target.node, target.port, target.instance.clone())?;
        // 存储端点可能分别使用内网地址和本机隧道。随机小对象读回验证两端实际共享同一桶。
        let key = format!("probes/{rid}");
        let probe = tempfile::NamedTempFile::new()?;
        std::fs::write(probe.path(), rid)?;
        let sha = artifact::put_async(&key, probe.path())
            .await
            .map_err(|_| incomplete())?;
        let mut j = Job::new(
            &s.team,
            &s.id,
            "pressure_prepare",
            json!({"_revision":s.revision,
            "sourceInstance":self.st.instance,"sourceRevision":reading.revision,
            "hostId":reading.sample["hostId"],"targetRevision":target.revision,
            "policy":reading.policy,"probe":sha}),
            rid,
        );
        j.admin = true;
        let prepared = j.send(&self.st, endpoint).await;
        let _ = artifact::remove_async(&key).await;
        prepared?;
        Ok(j)
    }

    pub(super) async fn transfer(
        &self,
        s: &mut Session,
        reading: &Reading,
        rid: &str,
        target: &Destination,
        mut j: Job,
    ) -> Result<()> {
        // 下载镜像可能耗时。准备结束后重新检查源任期、活动流和目标预留，不能凭旧观测冻结。
        let fresh = Reading::read(&self.st).await?.ok_or_else(stale)?;
        if !fresh.compatible(reading) || fresh.stage() != "migrate"
            || !sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM pressure_reservations r JOIN nodes n ON n.id=r.target
                 JOIN sessions s ON s.id=r.sid WHERE r.sid=$1 AND r.rid=$2 AND r.expires>$3
                   AND n.instance=$4 AND n.revision=$5 AND n.mode='ready' AND n.heartbeat>$6
                   AND n.health#>>'{memoryPressure,stage}'='normal' AND s.revision=$7 AND NOT s.cancel_requested)")
                .bind(&s.id).bind(rid).bind(now()+5.).bind(&target.instance).bind(target.revision)
                .bind(now()-15.).bind(s.revision).fetch_one(&self.st.db).await?
            || !self.idle_for_pressure(s).await? {
            return Err(stale())
        }
        self.pause(s, "pressure_checkpoint", rid, false).await?;
        // 在目标启动前核对源 cgroup 已清空，避免对仍有写入者的状态交接所有权。
        match std::fs::read_to_string(disk::group(&s.id).join("cgroup.events")) {
            Ok(events) if events.lines().any(|l| l == "populated 0") => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(stale()),
        }
        j.op = "pressure_accept".into();
        j.args["_revision"] = json!(s.revision);
        let endpoint = Endpoint::registered(&target.node, target.port, target.instance.clone())?;
        j.send(&self.st, endpoint).await?;
        // 目标已经完成就绪检查。仅清理本节点封存副本，跨代检查点由现有 GC 处理。
        if let Err(err) = disk::remove(&self.e.snapshot(&s.id)) {
            tracing::warn!(?err, "迁移源缓存留待清理");
        }
        Ok(())
    }

    pub(super) async fn recover_source(&self, mut s: Session, rid: &str) {
        if s.node != self.st.node || self.registered_pool().await.is_err() {
            return;
        }
        if s.state == "pausing" {
            // 上传失败先重试发布。存储仍不可用时只认本次完整密封的本地清单，不能用旧代覆盖。
            if self.reconcile(&mut s, rid).await.is_err() {
                if disk::populated(&s.id) || !s.checkpoint_hashes.is_null() {
                    return;
                }
                let copy = s.clone();
                let Ok(size) = self
                    .io(move |engine| {
                        crate::checkpoint::Checkpoint::of(&copy).load(
                            &engine.snapshot(&copy.id),
                            true,
                            None,
                            None,
                        )
                    })
                    .await
                else {
                    return;
                };
                s.size = size;
                s.light_sleep = false;
                s.expires = now() + s.cfg.retention as f64;
                if self
                    .st
                    .save(&mut s, "paused", "pressure_local_checkpoint", rid, 0)
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        // 不绕过压力准入。路由已经交给目标或无法重新准入时保留完整暂停点。
        let shape = s.cfg.shape;
        if s.state == "paused"
            && s.deadline > now()
            && s.expires > now()
            && scheduler::change(&self.st, &mut s, scheduler::Change::Wake, shape, rid)
                .await
                .is_ok()
        {
            let _ = self
                .restore(&mut s, "pressure_resume", rid, None, Instant::now())
                .await;
        }
    }

    /// 只接受内部签名任务。Job::handle 已持有本地实例锁，存储读取不能持有数据库行锁。
    pub(crate) async fn receive_pressure(&self, mut s: Session, j: &Job) -> Result<V> {
        let a = &j.args;
        let source = &s.node;
        let Some(domain) = crate::checkpoint::domain()? else {
            return Err(stale());
        };
        if !j.admin
            || a["_revision"] != s.revision
            || source == &self.st.node
            || !artifact::enabled()
            || self.registered_pool().await?.as_str() != s.cfg.pool.as_deref().unwrap_or("")
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pressure_reservations r JOIN nodes n ON n.id=r.target
                    WHERE r.sid=$1 AND r.rid=$2 AND r.source=$3 AND r.target=$4 AND r.expires>$5
                    AND n.instance=$6 AND n.revision=$7 AND n.mode='ready')",
            )
            .bind(&s.id)
            .bind(&j.rid)
            .bind(source)
            .bind(&self.st.node)
            .bind(now())
            .bind(&self.st.instance)
            .bind(a["targetRevision"].as_i64())
            .fetch_one(&self.st.db)
            .await?
        {
            return Err(stale());
        }
        if j.op == "pressure_prepare" {
            if !candidate(&s, now()) || !scheduler::accepts_load(&self.health()?, true, now()) {
                return Err(stale());
            }
            let temp = tempfile::tempdir()?;
            artifact::get_limited_async(
                &format!("probes/{}", j.rid),
                &temp.path().join("probe"),
                a["probe"].as_str().ok_or_else(stale)?,
                128,
            )
            .await
            .map_err(|_| incomplete())?;
            self.io(move |_| crate::builds::image::resolve(&s.cfg, &s.team))
                .await?;
            return Ok(V::Null);
        }
        let hashes = &s.checkpoint_hashes;
        if s.state != "paused"
            || s.disk_paused
            || s.deadline <= now()
            || s.expires <= now()
            || hashes["recoveryDomain"] != domain
            || !["manifest", "work.enc", "memory.enc"]
                .iter()
                .all(|f| hashes[*f].is_string())
        {
            return Err(stale());
        }
        // 在原端仍拥有封存副本时校验下载。提交前失败只留下可清理的密文，不会启动进程。
        let copy = s.clone();
        self.io(move |e| {
            remote::fetch(
                &remote::prefix(&copy),
                &e.snapshot(&copy.id),
                &copy.checkpoint_hashes,
            )
        })
        .await?;
        let mut tx = self.st.db.begin().await?;
        scheduler::reserve_migration(&mut tx, &s, &self.st.node, &domain).await?;
        let (policy,verify):(V,bool)=sqlx::query_as(
            "SELECT p.pressure_policy,
              (a.revision=$4 AND a.instance=$5 AND a.mode='ready' AND a.heartbeat>$6
               AND a.health#>>'{memoryPressure,hostId}'=$7 AND b.health#>>'{memoryPressure,hostId}'<>$7
               AND a.health->>'restoreProfile'=b.health->>'restoreProfile'
               AND a.pool=b.pool AND b.instance=$8 AND b.revision=$9 AND r.expires>$10)
             FROM pressure_reservations r JOIN nodes a ON a.id=r.source JOIN nodes b ON b.id=r.target
               JOIN pools p ON a.pool=p.id
             WHERE r.rid=$1 AND r.sid=$2 AND b.id=$3 AND a.id=$11 FOR UPDATE OF r FOR SHARE OF a")
            .bind(&j.rid).bind(&s.id).bind(&self.st.node).bind(a["sourceRevision"].as_i64())
            .bind(a["sourceInstance"].as_str()).bind(now()-15.).bind(a["hostId"].as_str())
            .bind(&self.st.instance).bind(a["targetRevision"].as_i64()).bind(now()).bind(source)
            .fetch_one(&mut *tx).await?;
        let policy: Policy = serde_json::from_value(policy)?;
        if !verify
            || policy.mode != "auto"
            || json!(policy) != a["policy"]
            || s.deadline <= now()
            || s.expires <= now()
        {
            return Err(stale());
        }
        let moved = sqlx::query(
            "UPDATE sessions SET node=$1 WHERE id=$2 AND team=$3 AND node=$4
                        AND revision=$5 AND state='paused' AND NOT active AND NOT cancel_requested",
        )
        .bind(&self.st.node)
        .bind(&s.id)
        .bind(&s.team)
        .bind(source)
        .bind(s.revision)
        .execute(&mut *tx)
        .await?;
        if moved.rows_affected() != 1 {
            return Err(stale());
        }
        s.node.clone_from(&self.st.node);
        Store::transition(&mut tx, &mut s, "resuming", "pressure_handoff", &j.rid, 0).await?;
        // 冷却与所有权一起提交。源节点在交接后失联也不能触发目标节点立即回迁。
        sqlx::query(
            "INSERT INTO pressure_events(node,ts,sid,action,result,reason)
            VALUES($1,$2,$3,'handoff','ok','ownership')",
        )
        .bind(&self.st.node)
        .bind(now())
        .bind(&s.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        // 只有已提交的新所有者能恢复。restore 失败时保留最新密封快照并转回 paused。
        self.restore(&mut s, "pressure_resume", &j.rid, None, Instant::now())
            .await?;
        Ok(json!({"revision":s.revision,"generation":s.generation}))
    }
}
