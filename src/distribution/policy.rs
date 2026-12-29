//! 从宿主机计数器计算两次巡检间的使用率。前台缺页由传输层单独处理。
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{fs, sync::Mutex, time::Instant};

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct Policy {
    p2p: bool,
    uploads: bool,
    upload_percent: u8,
    background_percent: u8,
    max_uploads: u8,
    max_sources: u8,
    cpu_percent: u8,
    network_percent: u8,
    disk_percent: u8,
    origin_fallback: bool,
    cross_zone: bool,
    pub seeds: Vec<String>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            p2p: false,
            uploads: false,
            upload_percent: 20,
            background_percent: 30,
            max_uploads: 8,
            max_sources: 4,
            cpu_percent: 80,
            network_percent: 75,
            disk_percent: 80,
            origin_fallback: true,
            cross_zone: false,
            seeds: vec![],
        }
    }
}
impl Policy {
    pub fn valid(&self) -> bool {
        [
            self.upload_percent,
            self.background_percent,
            self.cpu_percent,
            self.network_percent,
            self.disk_percent,
        ]
        .iter()
        .all(|v| (1..=100).contains(v))
            && (1..=64).contains(&self.max_uploads)
            && (1..=16).contains(&self.max_sources)
    }
    pub fn effective(
        &self,
        node: &str,
        zone: &str,
        mode: &str,
        paused: bool,
        h: &V,
        usage: Usage,
    ) -> V {
        let mut reasons = vec![];
        if paused {
            reasons.push("manual")
        }
        if mode != "ready" {
            reasons.push("drain")
        }
        // 不能在心跳已过期时把上一次正常水位当成仍有带宽和内存余量。
        let now = crate::model::now();
        let fresh = h["memoryPressure"]["observedAt"]
            .as_f64()
            .is_some_and(|at| (now - 15. ..=now + 2.).contains(&at));
        if !fresh || h["memoryPressure"]["stage"] != "normal" {
            reasons.push("memory")
        }
        if h["memoryPressure"]["migrating"] == true {
            reasons.push("migration")
        }
        if usage.cpu >= self.cpu_percent as f64 {
            reasons.push("cpu")
        }
        if usage.network >= self.network_percent as f64 {
            reasons.push("network")
        }
        let total = h["storageTotal"].as_f64().unwrap_or_default();
        if total <= 0.
            || 100. * (1. - h["storageFree"].as_f64().unwrap_or_default() / total)
                >= self.disk_percent as f64
        {
            reasons.push("disk")
        }
        // 等待 NBD、dm-clone 的虚拟 I/O 不能被当作磁盘已满，忙时只暂停回填。
        if usage.disk >= self.disk_percent as f64 {
            reasons.push("io")
        }
        let mut v = json!(self);
        v["seed"] = json!(self.seeds.iter().any(|id| id == node));
        v["zone"] = json!(zone);
        v["paused"] = json!(!reasons.is_empty());
        v["uploads"] = json!(self.p2p && self.uploads && reasons.is_empty());
        v["reasons"] = json!(reasons);
        v["usage"] = json!(usage);
        v
    }
}

#[derive(Default, Serialize)]
pub(super) struct Usage {
    pub(super) cpu: f64,
    pub(super) network: f64,
    pub(super) disk: f64,
}
struct Sample {
    at: Instant,
    total: u64,
    idle: u64,
    net: Vec<(String, u64, u64, f64)>,
    disk: Vec<(String, u64)>,
}
fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}
pub(super) fn sample() -> Usage {
    static LAST: Mutex<Option<Sample>> = Mutex::new(None);
    let stat = read("/proc/stat");
    let ticks: Vec<u64> = stat
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|v| v.parse().ok())
        .collect();
    let net = read("/proc/net/dev")
        .lines()
        .filter_map(|line| {
            let (dev, counters) = line.split_once(':')?;
            let dev = dev.trim();
            if dev == "lo" {
                return None;
            }
            let speed = std::env::var("OPENSANDBOX_LINK_MBPS")
                .unwrap_or_else(|_| read(&format!("/sys/class/net/{dev}/speed")))
                .trim()
                .parse::<f64>()
                .ok()?;
            if speed <= 0. {
                return None;
            }
            let mut fields = counters.split_whitespace();
            Some((
                dev.to_owned(),
                fields.next()?.parse().ok()?,
                fields.nth(7)?.parse().ok()?,
                speed,
            ))
        })
        .collect();
    let disk = read("/proc/diskstats")
        .lines()
        .filter_map(|l| {
            let mut fields = l.split_whitespace();
            let name = fields.nth(2)?;
            if ["nbd", "loop", "dm-", "ram", "zram"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                return None;
            }
            Some((name.to_owned(), fields.nth(9)?.parse().ok()?))
        })
        .collect();
    let current = Sample {
        at: Instant::now(),
        total: ticks.iter().sum(),
        idle: ticks.iter().skip(3).take(2).sum(),
        net,
        disk,
    };
    let mut last = LAST.lock().unwrap();
    let mut usage = Usage::default();
    if let Some(old) = last.as_ref() {
        let seconds = current.at.duration_since(old.at).as_secs_f64().max(0.001);
        let total = current.total.saturating_sub(old.total);
        if total > 0 {
            usage.cpu = 100. * total.saturating_sub(current.idle.saturating_sub(old.idle)) as f64
                / total as f64
        }
        // 不同链路分开计算，避免虚拟网卡重复计费。磁盘按最忙设备的 busy 毫秒计。
        for (name, rx, tx, speed) in &current.net {
            if let Some((_, r, t, _)) = old.net.iter().find(|v| &v.0 == name) {
                usage.network = usage.network.max(
                    rx.saturating_sub(*r).max(tx.saturating_sub(*t)) as f64 * 8.
                        / seconds
                        / speed
                        / 10000.,
                );
            }
        }
        for (name, ms) in &current.disk {
            if let Some((_, prev)) = old.disk.iter().find(|v| &v.0 == name) {
                usage.disk = usage
                    .disk
                    .max(ms.saturating_sub(*prev) as f64 / seconds / 10.)
            }
        }
    }
    *last = Some(current);
    usage
}
