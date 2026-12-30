//! 在线改配只短暂停止客体执行。暂停实例仅保存恢复时的目标规格。
use crate::{
    disk,
    lifecycle::elapsed,
    model::*,
    scheduler::{self, Change},
    worker::Worker,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    before: Shape,
    pub target: Shape,
    #[serde(rename = "requestID")]
    request_id: String,
    started_at: f64,
    duration_ms: i32,
    pause_window_ms: Option<i32>,
    outcome: String,
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    burst_until: Option<f64>,
}

impl Session {
    pub fn finish_resize(&mut self, outcome: &str, error: Option<&Fault>) {
        if let Some(record) = self.last_resize.as_mut() {
            let recovering = record.outcome == "rolling_back" && error.is_none();
            record.outcome = outcome.into();
            record.duration_ms = ((now() - record.started_at).max(0.) * 1000.) as i32;
            if recovering {
                // 首轮恢复命令未成功时，停顿上界必须覆盖后续节点对账时间。
                record.pause_window_ms = Some(record.duration_ms);
            }
            if let Some(e) = error {
                record.reason = Some(e.message.clone());
            }
        }
    }
}

// 阈值由节点运营方配置。缩容后利用率约翻倍，低水位必须低于高水位的一半。
fn setting(name: &str, default: f64, min: f64, max: f64) -> f64 {
    std::env::var(format!("OPENSANDBOX_SCALE_{name}"))
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| (min..=max).contains(v))
        .unwrap_or(default)
}

// 对齐 memory.high 的 90% 水位。实例的硬限制与节点剩余内存是两套独立信号。
pub(crate) fn near_memory_limit(bytes: u64, memory_mb: i64) -> bool {
    bytes >= memory_mb as u64 * MIB * 9 / 10
}

impl Worker {
    // 采样批次预筛后在执行前再次核实策略。未启用、过期、跨租约的观测都不能触发回收。
    pub(crate) async fn reclaim_pressure(&self) -> Option<bool> {
        let stage: String = sqlx::query_scalar(
            "SELECT n.health#>>'{memoryPressure,stage}' FROM nodes n JOIN pools p ON n.pool=p.id
             WHERE n.id=$1 AND n.instance=$2 AND n.heartbeat>$3::float8-15
             AND coalesce(p.pressure_policy->>'mode','auto')='auto'
             AND (n.health#>>'{memoryPressure,observedAt}')::float8 BETWEEN $3-15 AND $3+2",
        )
        .bind(&self.st.node)
        .bind(&self.st.instance)
        .bind(now())
        .fetch_optional(&self.st.db)
        .await
        .ok()??;
        match stage.as_str() {
            "normal" => Some(false),
            "reclaim" | "stop" | "migrate" | "pause" | "emergency" => Some(true),
            _ => None,
        }
    }

    // 固定规格也可在宿主受压时回收。与业务操作共用实例锁，跳过忙碌或已换代的实例。
    pub(crate) async fn reclaim_idle(&self, s: &Session, urgent: bool) -> Result<Option<i64>> {
        if !disk::reclaim::eligible(&s.id, urgent) {
            return Ok(None);
        }
        let Ok(_guard) = self.guard(&s.id).try_lock() else {
            return Ok(None);
        };
        let live = self.st.get(&s.team, &s.id).await?;
        if live.revision != s.revision
            || live.light_sleep
            || live
                .last_resize
                .as_ref()
                .and_then(|r| r.burst_until)
                .is_some_and(|until| until > now())
            || disk::pressure(&s.id, "cpu.pressure")
                .is_some_and(|v| v >= setting("CPU_PSI", 5., 0.01, 100.))
            || disk::pressure(&s.id, "memory.pressure")
                .is_some_and(|v| v >= setting("MEMORY_PSI", 1., 0.01, 100.))
            || !self.idle_for_pressure(&live).await?
            || self.reclaim_pressure().await != Some(urgent)
        {
            return Ok(None);
        }
        let sid = s.id.clone();
        self.io(move |e| {
            Ok(disk::reclaim::cold_pages(
                &disk::group(&sid),
                &e.bundle(&sid),
                urgent,
            )?)
        })
        .await
    }

    async fn scale_local(&self, s: &mut Session, bounds: Autoscaling, regular: bool) -> Result<()> {
        // 只用本次运行且规格一致的近期样本，避免恢复、变配前的高低负载触发反向调整。
        let current = s.cfg.shape;
        disk::memory_high(&s.id, current.memory, bounds.max.memory);
        // 每秒查看压力，只将受压资源升至已预留上限。保持期写入变配记录，接管后也不提前缩容。
        let cooldown = setting("COOLDOWN_SECONDS", 12., 0., 3600.);
        let mut burst = current;
        let cpu_pressure = disk::pressure(&s.id, "cpu.pressure")
            .is_some_and(|v| v >= setting("CPU_PSI", 5., 0.01, 100.));
        if cpu_pressure {
            burst.cpu = bounds.max.cpu;
        }
        let memory_pressure = disk::pressure(&s.id, "memory.pressure")
            .is_some_and(|v| v >= setting("MEMORY_PSI", 1., 0.01, 100.));
        // PSI 的十秒均值可能还未升高，逼近硬限制时不等待下一轮常规采样。
        let near_limit = current.memory < bounds.max.memory
            && std::fs::read_to_string(disk::group(&s.id).join("memory.current"))
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .is_some_and(|bytes| near_memory_limit(bytes, current.memory));
        if memory_pressure || near_limit {
            burst.memory = bounds.max.memory;
        }
        if burst != current {
            return self
                .apply_resize(s, burst, &id("burst"), Some(now() + cooldown))
                .await;
        }
        if !regular {
            return Ok(());
        }
        let hold = s
            .last_resize
            .as_ref()
            .and_then(|r| r.burst_until)
            .filter(|until| *until > now());
        let samples: Vec<(Option<f64>, f64)> = sqlx::query_as(
            "SELECT (values_json->>'cpuPercent')::float8, (values_json->>'memoryPercent')::float8
             FROM samples WHERE sid=$1 AND ts>$2 AND (values_json->>'cpuCount')::float8=$3
             AND (values_json->>'memoryMB')::bigint=$4 ORDER BY ts DESC LIMIT 3",
        )
        .bind(&s.id)
        .bind(s.changed.max(now() - 15.))
        .bind(current.cpu)
        .bind(current.memory)
        .fetch_all(&self.st.db)
        .await?;
        let Some(&(cpu, memory)) = samples.first() else {
            return Ok(());
        };
        // 扩容只需一次高负载，缩容要求连续三次低负载。减半后仍低于扩容阈值。
        let cpu_high = setting("CPU_HIGH", 75., 10., 100.);
        let memory_high = setting("MEMORY_HIGH", 70., 10., 100.);
        let low = setting("LOW", 30., 0., 49.).min(cpu_high.min(memory_high) * 0.49);
        let mut target = current;
        if cpu_pressure || cpu.is_some_and(|v| v >= cpu_high) {
            target.cpu = (current.cpu * 2.).min(bounds.max.cpu);
        } else if hold.is_none()
            && samples.len() == 3
            && samples.iter().all(|v| v.0.is_some_and(|x| x <= low))
        {
            target.cpu = ((current.cpu * 2.).ceil() / 4.).max(bounds.min.cpu);
        }
        if memory_pressure || memory >= memory_high {
            target.memory = (current.memory * 2).min(bounds.max.memory);
        } else if hold.is_none() && samples.len() == 3 && samples.iter().all(|v| v.1 <= low) {
            target.memory = ((current.memory + 1) / 2).max(bounds.min.memory);
        }
        // 常规扩容同样保留冷却期，避免短突发刚结束便触发反向变配。
        let hold = if target.memory > current.memory || target.cpu > current.cpu {
            Some(now() + cooldown)
        } else {
            hold
        };
        self.apply_resize(s, target, &id("autoscale"), hold).await
    }

    // 只对已生效的 cgroup 分段计量；推荐值和等待节点落实的请求都不用于扣费。
    pub(crate) async fn observe_autoscaling(&self, s: &mut Session, regular: bool) -> Result<()> {
        let Some(bounds) = s.cfg.autoscaling else {
            return Ok(());
        };
        if s.light_sleep || s.inflight {
            return Ok(());
        }
        let initial = s.cfg.shape.memory;
        let result = self.scale_local(s, bounds, regular).await;
        if result.is_ok() && s.cfg.shape.memory != initial {
            disk::memory_high(&s.id, s.cfg.shape.memory, bounds.max.memory);
        }
        result
    }

    pub(crate) async fn resource_status(
        &self,
        s: &Session,
        row: &mut V,
        inspect: bool,
    ) -> Result<()> {
        let stats = match s.state.as_str() {
            "running" => {
                let current = self.usage(&s.id).await?;
                row["actual"] = json!(current);
                Some(current)
            }
            "paused" => {
                // 暂停期没有活跃 cgroup，不能把捕获时用量显示成实时用量。
                row["captured"] = json!(s.captured);
                s.captured.clone()
            }
            _ => None,
        };
        if let Some(used) = stats {
            let mut floor = disk::minimum(&used);
            if s.cfg.browser {
                floor.memory = floor.memory.max(512);
            }
            row["minimum"] = json!(floor);
        }
        if inspect {
            // 时间和 CPU 差值必须来自同一条采样。旧读数仅保留时间，不作为当前用量返回。
            let (rates, cores, sampled_at): (V, Option<V>, Option<f64>) = sqlx::query_as(
                "SELECT to_jsonb(p), CASE WHEN a.ts>$2 THEN a.values_json->'cores' END, a.ts
                 FROM billing_prices p LEFT JOIN
                 (SELECT ts,values_json FROM samples WHERE sid=$1 ORDER BY ts DESC LIMIT 1) a ON true",
            )
            .bind(&s.id)
            .bind((now() - 16.).max(s.changed))
            .fetch_one(&self.st.db)
            .await?;
            row["hourlyRates"] = rates;
            if s.state == "running" {
                row["actual"]["cores"] = json!(cores);
                row["actual"]["cpuSampledAt"] = json!(sampled_at);
            }
        }
        Ok(())
    }

    pub(crate) async fn resize(&self, s: &mut Session, args: &V, rid: &str) -> Result<()> {
        if s.cfg.autoscaling.is_some() {
            return Err(Fault::conflict("自动伸缩实例不支持手动变配"));
        }
        if s.light_sleep {
            return Err(Fault::conflict("请先唤醒浅休眠实例再调整规格"));
        }
        if s.inflight || !matches!(&*s.state, "running" | "paused") {
            return Err(Fault::conflict("当前状态不支持变配"));
        }
        let before = s.cfg.shape;
        if !args["expected"].is_null() && before != before.patch(&args["expected"])? {
            return Err(Fault::conflict("当前规格已变化，请刷新后重试"));
        }
        if !["cpuCount", "memoryMB", "diskSizeMB"]
            .iter()
            .any(|k| !args[k].is_null())
        {
            return Err(Fault::bad("请提供至少一个新的资源规格"));
        }
        self.apply_resize(s, before.patch(args)?, rid, None).await
    }

    async fn apply_resize(
        &self,
        s: &mut Session,
        target: Shape,
        rid: &str,
        burst_until: Option<f64>,
    ) -> Result<()> {
        let before = s.cfg.shape;
        if target == before {
            return Ok(());
        }
        // 暂停和运行中的实例共用工作盘约束，CPU 和内存变配不改变卷的规格。
        if target.disk != before.disk {
            crate::catalog::check_workspace(&s.cfg, target.disk)?;
        }
        let start = Instant::now();
        s.last_resize = Some(Record {
            before,
            target,
            request_id: rid.into(),
            started_at: now(),
            duration_ms: 0,
            pause_window_ms: None,
            outcome: "resizing".into(),
            reason: None,
            burst_until,
        });
        let mode = if s.state == "paused" {
            Change::Paused
        } else {
            Change::Live
        };
        let revision = s.revision;
        let admission = async {
            if mode == Change::Live
                && s.cfg.autoscaling.is_some()
                && target.memory > before.memory
                && !self.allows_memory_growth((target.memory - before.memory) as u64 * MIB)
            {
                return Err(Fault::capacity());
            }
            if s.cfg.browser && target.memory < 512 {
                return Err(Fault::conflict("浏览器模板至少需要 512 MiB 内存"));
            }
            if mode == Change::Paused {
                disk::fits(
                    before,
                    target,
                    s.captured
                        .as_ref()
                        .ok_or_else(|| Fault::conflict("缺少暂停前用量"))?,
                )?;
            }
            scheduler::change(&self.st, s, mode, target, rid).await
        }
        .await;
        if let Err(err) = admission {
            // 记录业务拒绝，事务状态未知时不能用本地副本覆盖数据库。
            if s.revision == revision
                && matches!(
                    err.reason.as_str(),
                    "conflict"
                        | "quota"
                        | "team_quota"
                        | "capacity"
                        | "runtime_unavailable"
                        | "forbidden"
                )
            {
                let state = s.state.clone();
                s.finish_resize("refused", Some(&err));
                self.st
                    .save(s, &state, "resize_refused", rid, elapsed(start))
                    .await?;
            }
            return Err(err);
        }
        if mode == Change::Paused {
            return Ok(());
        }
        let id = s.id.clone();
        // 记录从检查挂起状态到恢复回包的窗口，包含运行时通信，作为实际停顿的上界。
        let result = self
            .io(move |e| {
                let t = Instant::now();
                Ok((e.resize(&id, target), elapsed(t)))
            })
            .await;
        let changed = match result {
            Ok((result, ms)) => {
                s.last_resize.as_mut().unwrap().pause_window_ms = Some(ms);
                result
            }
            Err(e) => Err(e),
        };
        if let Err(err) = changed {
            // 部分失败时保留回滚意图，只有回读原值且完成解冻才重新接受写入。
            s.resizing = Some(before);
            s.finish_resize("rolling_back", Some(&err));
            self.st
                .save(s, "resizing", "resize_rollback", rid, 0)
                .await?;
            let sid = s.id.clone();
            if err.reason != "resize_unknown"
                && self.usage(&s.id).await?.shape == before
                && !self.io(move |e| e.is_paused(&sid)).await?
            {
                s.resizing = None;
                let event = if err.code == 409 {
                    "resize_refused"
                } else {
                    "resize_failed"
                };
                s.finish_resize("rolled_back", Some(&err));
                self.st
                    .save(s, "running", event, rid, elapsed(start))
                    .await?;
            }
            return Err(err);
        }
        s.resizing = None;
        s.cfg.shape = target;
        // 后台变配不算用户活动，不能推迟浅休眠或空闲回收。
        let event = if s.cfg.autoscaling.is_some() {
            "local_autoscale"
        } else {
            s.last = now();
            "resize"
        };
        s.finish_resize("applied", None);
        self.st.save(s, "running", event, rid, elapsed(start)).await
    }
}
