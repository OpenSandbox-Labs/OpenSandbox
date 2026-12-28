//! 以宿主机和 Worker 祖先 cgroup 为边界。沙箱自己的硬限额不会触发整机迁移。
use crate::{
    model::{digest, now},
    pools::Policy,
    store::Store,
};
use serde_json::{Value as V, json};
use std::{
    fs,
    path::{Component, Path},
    time::Duration,
};
use tokio::sync::watch;

fn host_id() -> Option<String> {
    // 不上报原始硬件标识。缺少可信标识时不允许把不同的 Worker 名当作不同宿主。
    ["/sys/class/dmi/id/product_uuid", "/etc/machine-id"]
        .iter()
        .find_map(|file| {
            let id = fs::read_to_string(file)
                .ok()?
                .trim()
                .replace('-', "")
                .to_ascii_lowercase();
            (id.len() == 32
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && id != "0".repeat(32)
                && id != "f".repeat(32))
            .then(|| digest(format!("opensandbox/host/v1/{id}")))
        })
}

#[derive(Default, Clone, Copy)]
struct Sample {
    total: u64,
    available: u64,
    headroom: u64,
    used: f64,
    some: f64,
    full: f64,
    high: u64,
    max: u64,
    oom: u64,
    at: f64,
}

fn field(s: &str, name: &str) -> Option<u64> {
    s.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        if parts.next()? == name {
            parts.next()?.parse().ok()
        } else {
            None
        }
    })
}

impl Sample {
    fn limit(&mut self, total: u64, free: u64) -> Option<()> {
        if total == 0 || free > total {
            return None;
        }
        // 最小剩余字节用于准入，最大相对压力用于分级，二者可能来自不同祖先。
        self.available = self.available.min(free);
        self.total = self.total.min(total);
        self.headroom = self.headroom.min(free.saturating_sub(total / 20));
        self.used = self.used.max(100. * (total - free) as f64 / total as f64);
        Some(())
    }

    fn psi(&mut self, text: &str) -> Option<()> {
        let value = |kind: &str| {
            text.lines()
                .find(|l| l.starts_with(kind))?
                .split_whitespace()
                .find_map(|v| v.strip_prefix("avg10=")?.parse::<f64>().ok())
                .filter(|v| (0. ..=100.).contains(v))
        };
        self.some = self.some.max(value("some ")?);
        self.full = self.full.max(value("full ")?);
        Some(())
    }

    fn ancestor(&mut self, dir: &Path) -> Option<()> {
        let read = |name| fs::read_to_string(dir.join(name)).ok();
        // systemd 可只在祖先启用内存控制器。仅在上一级明确未下放时跳过该层。
        let current = match read("memory.current") {
            Some(raw) => raw.trim().parse::<u64>().ok()?,
            None => {
                let enabled =
                    fs::read_to_string(dir.parent()?.join("cgroup.subtree_control")).ok()?;
                return (!enabled.split_whitespace().any(|v| v == "memory")).then_some(());
            }
        };
        for file in ["memory.max", "memory.high"] {
            let raw = read(file)?;
            if raw.trim() != "max" {
                let limit = raw.trim().parse::<u64>().ok()?;
                self.limit(limit, limit.saturating_sub(current))?;
            }
        }
        // local 防止沿祖先链重复统计子树事件，缺少 local 时只用层级计数判断是否增长。
        let events = read("memory.events.local").or_else(|| read("memory.events"))?;
        self.high += field(&events, "high")?;
        self.max += field(&events, "max")?;
        self.oom += field(&events, "oom")? + field(&events, "oom_kill")?;
        self.psi(&read("memory.pressure")?)
    }
}

fn collect() -> Option<Sample> {
    let mem = fs::read_to_string("/proc/meminfo").ok()?;
    let mut s = Sample {
        available: u64::MAX,
        headroom: u64::MAX,
        total: u64::MAX,
        at: now(),
        ..Default::default()
    };
    s.limit(
        field(&mem, "MemTotal:")?.checked_mul(1024)?,
        field(&mem, "MemAvailable:")?.checked_mul(1024)?,
    )?;
    s.psi(&fs::read_to_string("/proc/pressure/memory").ok()?)?;
    let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = Path::new(groups.lines().find_map(|l| l.strip_prefix("0::/"))?);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let root = Path::new("/sys/fs/cgroup");
    for parent in relative.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        s.ancestor(&root.join(parent))?;
    }
    Some(s)
}

#[derive(Default)]
struct History {
    last: Option<Sample>,
    rate: f64,
    migrating: bool,
}

impl History {
    fn update(&mut self, s: Sample, policy: &Policy, p95: f64, host: Option<&str>) -> V {
        let prev = self
            .last
            .replace(s)
            .filter(|p| (0.5..=8.).contains(&(s.at - p.at)) && p.total == s.total)
            .unwrap_or(s);
        // 只对连续两段下降做外推，单次拉镜像或偶发抖动不触发预测性迁移。
        let rate = headroom_drop(prev, s);
        let growth = rate.min(self.rate);
        self.rate = rate;
        let seconds = (growth > 0.).then(|| s.headroom as f64 / growth);
        let oom = s.oom.saturating_sub(prev.oom);
        let max = s.max.saturating_sub(prev.max);
        let high = s.high.saturating_sub(prev.high);
        let predicted = s.used >= 70. && seconds.is_some_and(|t| t <= p95 + 6.);
        let trigger = s.used >= policy.trigger_percent as f64;
        self.migrating =
            trigger || predicted || (self.migrating && s.used >= policy.stop_percent as f64);
        // 预测窗口含三次心跳的安全余量。已经来不及完成一次迁移时禁止并发制作检查点。
        let (stage, reason) = if oom > 0 {
            ("emergency", "oom")
        } else if s.used >= 95. {
            ("emergency", "reserve")
        } else if predicted && seconds.is_some_and(|t| t < p95) {
            ("emergency", "insufficient_time")
        } else if s.used >= 90. {
            ("pause", "critical")
        } else if trigger {
            ("migrate", "threshold")
        } else if predicted {
            ("migrate", "forecast")
        } else if self.migrating {
            ("migrate", "hysteresis")
        } else if max > 0 {
            ("stop", "memory_max")
        } else if s.full >= 2. || s.some >= 10. {
            ("stop", "psi")
        } else if s.used >= 80. {
            ("stop", "headroom")
        } else if high > 0 {
            ("reclaim", "memory_high")
        } else if s.some >= 5. {
            ("reclaim", "psi")
        } else if s.used >= 70. {
            ("reclaim", "headroom")
        } else {
            ("normal", "healthy")
        };
        json!({"hostId":host,"totalBytes":s.total,"availableBytes":s.available,"headroomBytes":s.headroom,"usedPercent":s.used,
            "psiSome10":s.some,"psiFull10":s.full,"growthBytesPerSec":growth,"secondsToReserve":seconds,
            "stage":stage,"reason":reason,"migrating":self.migrating,"observedAt":s.at,
            "eventDelta":{"high":high,"max":max,"oom":oom},"migrationP95Seconds":p95})
    }
}

fn headroom_drop(prev: Sample, s: Sample) -> f64 {
    if s.at <= prev.at {
        return 0.;
    }
    prev.headroom.saturating_sub(s.headroom) as f64 / (s.at - prev.at)
}

pub(super) fn unknown(reason: &str) -> V {
    json!({"hostId":null,"totalBytes":null,"availableBytes":null,"usedPercent":null,
        "psiSome10":null,"psiFull10":null,"growthBytesPerSec":null,"secondsToReserve":null,
        "stage":"unknown","reason":reason,"migrating":false,"observedAt":now()})
}

pub(super) async fn monitor(st: Store, tx: watch::Sender<V>) {
    let mut history = History::default();
    let host = host_id();
    loop {
        let p = tokio::time::timeout(
            Duration::from_secs(1),
            crate::pressure::policy_for_node(&st),
        )
        .await;
        let report = match p {
            Ok(Ok((policy, p95))) => match tokio::task::spawn_blocking(collect).await {
                Ok(Some(sample)) => history.update(sample, &policy, p95, host.as_deref()),
                _ => unknown("sampling_failed"),
            },
            _ => unknown("policy_unavailable"),
        };
        if tx.send(report).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(percent: u64, at: f64) -> Sample {
        Sample {
            total: 1000,
            available: 1000 - 10 * percent,
            headroom: (950u64).saturating_sub(10 * percent),
            used: percent as f64,
            at,
            ..Default::default()
        }
    }

    #[test]
    fn stages_and_recovery_latch() {
        let policy = Policy::default();
        let mut h = History::default();
        for (i, (pct, stage)) in [
            (69, "normal"),
            (70, "reclaim"),
            (80, "stop"),
            (85, "migrate"),
            (90, "pause"),
            (95, "emergency"),
            (83, "migrate"),
            (75, "migrate"),
            (74, "reclaim"),
            (65, "normal"),
        ]
        .into_iter()
        .enumerate()
        {
            // 独立静态水位，不以突发增长改变阶段。
            let v = h.update(sample(pct, i as f64 * 10.), &policy, 2., None);
            assert_eq!(v["stage"], stage, "{pct}");
            assert_eq!(
                v["migrating"],
                matches!(stage, "migrate" | "pause" | "emergency")
            );
        }
        let custom = Policy {
            trigger_percent: 73,
            stop_percent: 60,
            ..policy
        };
        assert_eq!(
            h.update(sample(73, 100.), &custom, 1., None)["stage"],
            "migrate"
        );
        assert_eq!(
            h.update(sample(59, 102.), &custom, 1., None)["stage"],
            "normal"
        );
    }

    #[test]
    fn predict_only_sustained_growth_and_account_for_tail_latency() {
        for (p95, stage) in [(1., "stop"), (10., "migrate"), (16., "emergency")] {
            let mut h = History::default();
            let observe =
                |h: &mut History, p, t| h.update(sample(p, t), &Policy::default(), p95, None);
            observe(&mut h, 76, 0.);
            assert!(observe(&mut h, 78, 2.)["secondsToReserve"].is_null());
            let v = observe(&mut h, 80, 4.);
            assert_eq!(v["growthBytesPerSec"], 10.);
            assert_eq!(v["secondsToReserve"], 15.);
            assert_eq!(v["stage"], stage);
            assert!(observe(&mut h, 65, 6.)["secondsToReserve"].is_null());
        }
    }

    #[test]
    fn ancestor_headroom_psi_events_and_counter_reset() {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str, value: &str| fs::write(dir.path().join(name), value).unwrap();
        put("memory.current", "400");
        put("memory.high", "600");
        put("memory.max", "max");
        put(
            "memory.pressure",
            "some avg10=2.80 total=0\nfull avg10=0.50 total=0\n",
        );
        put("memory.events.local", "high 7\nmax 5\noom 2\noom_kill 1\n");
        let mut s = sample(60, 0.);
        s.ancestor(dir.path()).unwrap();
        assert_eq!((s.available, s.total, s.some, s.full), (200, 600, 2.8, 0.5));
        assert!((s.used - 66.6667).abs() < 0.001);
        let mut h = History::default();
        let update = |h: &mut History, s| h.update(s, &Policy::default(), 1., None);
        assert_eq!(update(&mut h, s)["stage"], "normal");
        s.at += 2.;
        s.high += 1;
        assert_eq!(update(&mut h, s)["reason"], "memory_high");
        s.at += 2.;
        s.max += 1;
        assert_eq!(update(&mut h, s)["reason"], "memory_max");
        s.at += 2.;
        s.oom += 1;
        assert_eq!(update(&mut h, s)["reason"], "oom");
        s.at += 2.;
        s.oom = 0;
        assert_eq!(update(&mut h, s)["stage"], "normal");
        s.full = 3.;
        s.at += 2.;
        assert_eq!(update(&mut h, s)["reason"], "psi");
        put("memory.max", "430");
        s.ancestor(dir.path()).unwrap();
        assert_eq!(s.available, 30);
        put("memory.high", "unreadable");
        assert!(s.ancestor(dir.path()).is_none());
        assert!(unknown("sampling_failed")["availableBytes"].is_null());
    }
}
