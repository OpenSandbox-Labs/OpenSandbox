//! 只由持有节点租约的 Worker 做减载。快照和网络 I/O 在数据库事务之外执行。
use crate::{model::*, pools::Policy, store::Store};
use serde_json::Value as V;

// 以 gVisor 实际识别的客体能力为准。宿主内核报告的调试标记可能不同，
// 直接比较 /proc/cpuinfo 会误拒兼容节点。探测失败时继续禁止自动迁入。
pub(crate) fn profile() -> Option<&'static String> {
    static PROFILE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PROFILE
        .get_or_init(|| {
            use sha2::{Digest, Sha256};
            let runsc = crate::store::home().join(".cache/runsc");
            let cpu = std::process::Command::new(&runsc)
                .arg("cpu-features")
                .output()
                .ok()?;
            if !cpu.status.success() {
                return None;
            }
            let text = std::str::from_utf8(&cpu.stdout).ok()?.trim();
            if text.is_empty() {
                return None;
            }
            let mut flags: Vec<_> = text.split(',').collect();
            flags.sort_unstable();
            let mut hash = Sha256::new();
            hash.update(std::env::consts::ARCH);
            hash.update(flags.join(","));
            hash.update(env!("CARGO_PKG_VERSION"));
            let mut file = std::fs::File::open(runsc).ok()?;
            std::io::copy(&mut file, &mut hash).ok()?;
            Some(hex::encode(hash.finalize()))
        })
        .as_ref()
}

pub(crate) async fn policy_for_node(st: &Store) -> Result<(Policy, f64)> {
    // 近期成功迁移的总耗时包括制作、上传、切换及首次就绪。无本机样本时保守留出 15 秒。
    let (config, p95): (V, f64) = sqlx::query_as(
        "SELECT p.pressure_policy, coalesce((SELECT percentile_disc(.95) WITHIN GROUP (ORDER BY duration_ms)/1000.0
           FROM (SELECT duration_ms FROM pressure_events WHERE node=$1 AND action='migrate'
              AND result='ok' AND duration_ms IS NOT NULL ORDER BY ts DESC LIMIT 100) recent),15)::float8
         FROM nodes n JOIN pools p ON p.id=n.pool WHERE n.id=$1 AND n.instance=$2")
        .bind(&st.node).bind(&st.instance).fetch_one(&st.db).await?;
    let policy: Policy = serde_json::from_value(config)?;
    policy.validate()?;
    Ok((policy, p95))
}

mod migration;

use crate::{disk, worker::Worker};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::task::JoinSet;

/// 决策使用与调度器同一份已提交心跳。观测陈旧、丢失租约或运维停调时不对旧数据做处置。
struct Reading {
    pool: String,
    revision: i64,
    policy: Policy,
    sample: V,
    domain: Option<String>,
}
impl Reading {
    fn stage(&self) -> &str {
        self.sample["stage"].as_str().unwrap_or("unknown")
    }
    fn actionable(&self) -> bool {
        self.policy.mode == "auto" && matches!(self.stage(), "migrate" | "pause")
    }
    fn compatible(&self, before: &Self) -> bool {
        self.actionable()
            && self.revision == before.revision
            && self.pool == before.pool
            && self.policy == before.policy
            && self.domain == before.domain
            && self.sample["hostId"] == before.sample["hostId"]
    }
    async fn read(st: &Store) -> Result<Option<Self>> {
        let row:Option<(String,i64,V,V,Option<String>)>=sqlx::query_as(
            "SELECT n.pool,n.revision,p.pressure_policy,n.health->'memoryPressure',n.health->>'recoveryDomain'
             FROM nodes n JOIN pools p ON p.id=n.pool WHERE n.id=$1 AND n.instance=$2
             AND n.mode='ready' AND p.mode='ready' AND n.heartbeat>$3
             AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
             AND (n.health#>>'{memoryPressure,observedAt}')::float8 BETWEEN $3 AND $4")
            .bind(&st.node).bind(&st.instance).bind(now()-8.).bind(now()+2.).fetch_optional(&st.db).await?;
        let Some((pool, revision, config, sample, domain)) = row else {
            return Ok(None);
        };
        let policy: Policy = serde_json::from_value(config)?;
        policy.validate()?;
        Ok(Some(Self {
            pool,
            revision,
            policy,
            sample,
            domain,
        }))
    }
}

async fn event(
    st: &Store,
    sid: Option<&str>,
    action: &str,
    result: &str,
    reason: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO pressure_events(node,ts,sid,action,result,reason) VALUES($1,$2,$3,$4,$5,$6)",
    )
    .bind(&st.node)
    .bind(now())
    .bind(sid)
    .bind(action)
    .bind(result)
    .bind(reason)
    .execute(&st.db)
    .await?;
    Ok(())
}

fn candidate(s: &Session, at: f64) -> bool {
    // 共享卷由同池目标节点按原 ID 重挂。本地卷、子任务及仅本机可用的输入不能随检查点搬运。
    s.state == "running"
        && s.last + 3. <= at
        && s.deadline > at
        && !s.inflight
        && !s.cfg.trial
        && s.cfg.warm.is_none()
        && !s.disk_paused
        && s.resizing.is_none()
        && s.cfg.mounts.iter().all(|m| m.shared)
        && s.cfg.source.is_none()
        && s.cfg.artifact.is_none()
        && !s.cfg.exclusive.starts_with("subtask:")
        && s.cfg.pool.is_some()
}

// 先比较私有内存与最近快照大小；共享只读页不计释放收益。用上次活跃时间打破平局。
fn priority(s: &Session, private: u64) -> (u64, u64, std::cmp::Reverse<u64>) {
    (
        private.saturating_mul(1024) / (s.size / MIB + 32),
        private,
        std::cmp::Reverse(s.last as u64),
    )
}

impl Worker {
    async fn relieve(&self, reading: Reading) -> Result<()> {
        let now_at = now();
        let rows:Vec<V> = sqlx::query_scalar(
            "SELECT doc FROM sessions s WHERE node=$1 AND state='running' AND NOT cancel_requested
               AND NOT EXISTS(SELECT FROM pressure_events e WHERE e.sid=s.id AND
                 ((e.ts>$2 AND e.action IN ('migrate','handoff') AND e.result='ok' AND $4)
                   OR (e.ts>$3-10 AND e.action IN ('migrate','pause') AND e.result='failed')))
               AND NOT EXISTS(SELECT FROM pressure_reservations r WHERE r.sid=s.id AND r.expires>$3)")
            .bind(&self.st.node).bind(now_at-reading.policy.cooldown_seconds as f64).bind(now_at)
            // 迁移冷却只防止回迁。水位继续上升时仍允许完整暂停，失败后稍候再试以免反复占用带宽。
            .bind(reading.stage()=="migrate")
            .fetch_all(&self.st.db).await?;
        let mut choices = Vec::new();
        for row in rows {
            let s: Session = serde_json::from_value(row)?;
            if candidate(&s, now_at)
                && s.cfg.pool.as_deref() == Some(&reading.pool)
                && !self.e.bundle(&s.id).join("resolv.conf").exists()
                && (reading.stage() != "pause" || s.cfg.auto_pause)
            {
                let private = disk::reclaim::private_bytes(&s.id).unwrap_or_default();
                choices.push((priority(&s, private), s));
            }
        }
        choices.sort_unstable_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        for (_, prior) in choices {
            let Ok(mut guard) = self.guard(&prior.id).try_lock() else {
                continue;
            };
            let mut s = self.st.get(&prior.team, &prior.id).await?;
            if s.revision != prior.revision
                || !candidate(&s, now())
                || !self.idle_for_pressure(&s).await?
            {
                continue;
            }
            let Some(current) = Reading::read(&self.st).await? else {
                return Ok(());
            };
            if !current.compatible(&reading) {
                return Ok(());
            }
            let rid = id("pressure");
            let started = Instant::now();
            let target = if current.stage() == "migrate" {
                self.reserve_destination(&s, &current, &rid).await?
            } else {
                None
            };
            let action = if target.is_some() { "migrate" } else { "pause" };
            if target.is_none()
                && (!s.cfg.auto_pause
                    || (current.stage() == "migrate" && !current.policy.pause_on_no_target))
            {
                continue;
            }
            let reason = if action == "migrate" {
                current.sample["reason"].as_str().unwrap_or("threshold")
            } else if current.stage() == "pause" {
                "critical"
            } else {
                "no_target"
            };
            // 对象存储探测与镜像拉取在锁外进行。用户在预检时写入的新版次会使本次迁移失效。
            let before;
            let result = if let Some(dest) = &target {
                drop(guard);
                let prep = self.prepare_transfer(&s, &current, &rid, dest).await;
                guard = self.guard(&prior.id).lock().await;
                before = disk::reclaim::private_bytes(&s.id);
                match prep {
                    Ok(job) => self.transfer(&mut s, &current, &rid, dest, job).await,
                    Err(err) => Err(err),
                }
            } else {
                before = disk::reclaim::private_bytes(&s.id);
                self.pause(&mut s, "pressure_pause", &rid, false).await
            };
            // 失败也先撤销目标权利，再判断源端能否恢复。超时绝不重发写请求或同时唤醒两端。
            sqlx::query("DELETE FROM pressure_reservations WHERE sid=$1 AND rid=$2")
                .bind(&s.id)
                .bind(&rid)
                .execute(&self.st.db)
                .await?;
            let mut outcome = "ok";
            let mut why = reason;
            if let Err(err) = &result {
                // 预检让位给用户写入、删除和策略变更。尚未冻结的版本冲突无需唤醒，也不应触发故障告警。
                if target.is_some() && s.revision == prior.revision && matches!(err.code, 404 | 409)
                {
                    outcome = "skipped";
                    why = "stale";
                } else {
                    let fresh = self.st.get(&s.team, &s.id).await?;
                    if fresh.state != "running"
                        || !target.as_ref().is_some_and(|t| {
                            fresh.node == t.node && fresh.generation > s.generation
                        })
                    {
                        outcome = "failed";
                        why = &err.reason;
                        // 预检期间的用户暂停、删除或变配不能被当作本次失败而自动唤醒。
                        if s.revision > prior.revision && fresh.revision == s.revision {
                            self.recover_source(fresh, &rid).await;
                        }
                        crate::observe::incident(
                            &self.st,
                            "",
                            &self.st.node,
                            "pressure_transfer_failed",
                            "critical",
                            "压力处置未确认完成，请检查节点租约与最近一次检查点",
                            &rid,
                        )
                        .await?;
                    }
                }
            }
            drop(guard);
            let freed = if result.is_ok() {
                before.map(|v| v as i64)
            } else {
                None
            };
            sqlx::query("INSERT INTO pressure_events(node,ts,sid,action,result,reason,target,duration_ms,reclaimed_bytes)
                     VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(&self.st.node).bind(now()).bind(&s.id).bind(action).bind(outcome).bind(why)
                .bind(target.as_ref().map(|t|t.node.as_str())).bind(started.elapsed().as_millis() as i64)
                .bind(freed).execute(&self.st.db).await?;
            // 一次只处理一个实例。后续操作必须看见新的心跳，防止在旧水位上过度疏散。
            return Ok(());
        }
        Ok(())
    }
}

pub async fn run(w: Arc<Worker>) {
    let mut ongoing = JoinSet::new();
    let mut last = String::new();
    let mut observed = 0.;
    let mut mode = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        while let Some(result) = ongoing.try_join_next() {
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!(?result, "压力处置未完成，等待下轮观测");
            }
        }
        let Ok(Some(reading)) = Reading::read(&w.st).await else {
            last.clear();
            continue;
        };
        let sample = reading.sample["observedAt"].as_f64().unwrap_or_default();
        if sample <= observed {
            continue;
        }
        observed = sample;
        let changed = last != reading.stage() || mode != reading.policy.mode;
        if changed {
            mode.clone_from(&reading.policy.mode);
            last = reading.stage().into();
            if last != "normal" && reading.policy.mode != "off" {
                let _ = event(
                    &w.st,
                    None,
                    "pressure",
                    &last,
                    reading.sample["reason"].as_str().unwrap_or("unknown"),
                )
                .await;
            }
            if matches!(last.as_str(), "migrate" | "pause" | "emergency")
                && reading.policy.mode != "off"
            {
                let _ = crate::observe::incident(
                    &w.st,
                    "",
                    &w.st.node,
                    "node_memory_pressure",
                    "critical",
                    "节点内存余量不足，已停止新增调度，请检查可用容量和压力处置记录",
                    &id("pressure"),
                )
                .await;
            }
        }
        // 紧急保留区不再分配检查点临时内存。持续压力下按池限并发，默认一次一例。
        if !changed
            && reading.actionable()
            && ongoing.len() < reading.policy.max_concurrent as usize
        {
            let worker = w.clone();
            ongoing.spawn(async move { worker.relieve(reading).await });
        }
    }
}
