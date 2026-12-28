//! 序号仅在本副本本轮索引内有效，数据库始终按节点 ID 重新鉴权和锁定。
use roaring::RoaringBitmap;
use serde_json::{Value as V, json};
use std::collections::HashMap;

#[derive(Default)]
pub struct Index {
    ids: HashMap<String, u32>,
    entries: Vec<(String, String, String, Vec<String>, f64)>,
    regions: HashMap<String, RoaringBitmap>,
    pools: HashMap<String, RoaringBitmap>,
    images: HashMap<String, RoaringBitmap>,
}
impl Index {
    pub fn update(
        &mut self,
        id: String,
        region: String,
        pool: String,
        images: Vec<String>,
        heartbeat: f64,
    ) {
        let slot = *self
            .ids
            .entry(id.clone())
            .or_insert(self.entries.len() as u32);
        if let Some((_, r, p, old, ts)) = self.entries.get_mut(slot as usize) {
            if *r == region && *p == pool && *old == images {
                *ts = heartbeat;
                return;
            }
            self.regions.get_mut(r).unwrap().remove(slot);
            self.pools.get_mut(p).unwrap().remove(slot);
            for image in old {
                self.images.get_mut(image).unwrap().remove(slot);
            }
        }
        self.regions.entry(region.clone()).or_default().insert(slot);
        self.pools.entry(pool.clone()).or_default().insert(slot);
        for image in &images {
            self.images.entry(image.clone()).or_default().insert(slot);
        }
        let item = (id, region, pool, images, heartbeat);
        if slot as usize == self.entries.len() {
            self.entries.push(item)
        } else {
            self.entries[slot as usize] = item
        }
    }
    pub fn candidates(
        &self,
        region: &str,
        pool: Option<&str>,
        image: Option<&str>,
        since: f64,
    ) -> Option<Vec<String>> {
        let mut bits = self.regions.get(region)?.clone();
        if let Some(p) = pool {
            bits &= self.pools.get(p)?;
        }
        if let Some(i) = image {
            bits &= self.images.get(i)?;
        }
        let ids: Vec<_> = bits
            .iter()
            .filter_map(|bit| {
                let row = &self.entries[bit as usize];
                (row.4 > since).then(|| row.0.clone())
            })
            .collect();
        (!ids.is_empty()).then_some(ids)
    }
}

// 一个节点的 IO 拥塞不应收紧其他机器或其他资源。缺少某项 PSI 时，该项只按物理容量准入。
pub(crate) fn adaptive_node(config: &V, health: &V) -> V {
    let psi = &health["placement"]["pressurePercent10s"];
    let pressure = &health["memoryPressure"];
    let mut ratios = config.clone();
    for (key, signal) in [("cpu", "cpu"), ("memory", "memory"), ("disk", "io")] {
        let value = psi[signal].as_f64().unwrap_or(100.);
        let mut keep = ((90. - value) / 30.).clamp(0., 1.);
        if key == "memory" && health.get("memoryPressure").is_some() {
            // 从回收线到停调线只收紧内存，防止低 PSI 掩盖正在耗尽的余量。
            let used = pressure["usedPercent"].as_f64().unwrap_or(100.);
            keep = match pressure["stage"].as_str() {
                Some("normal") => keep,
                // PSI、memory.high 也可提前触发回收，此时至多再保留一半超卖余量。
                Some("reclaim") => keep.min(((80. - used) / 10.).clamp(0., 0.5)),
                _ => 0.,
            };
        }
        let cap = config[key].as_f64().unwrap_or(1.);
        ratios[key] = json!(1. + (cap - 1.) * keep);
    }
    ratios
}

// 与 Worker 的紧急保留线一致。父 cgroup 可能比整机更早耗尽内存。
pub(crate) fn available_memory(health: &V) -> u64 {
    let host = health["memoryAvailable"].as_u64().unwrap_or_default();
    let Some(p) = health.get("memoryPressure") else {
        return host;
    };
    let free = p["availableBytes"].as_u64().unwrap_or_default();
    let reserve = p["totalBytes"].as_u64().unwrap_or_default() / 20;
    // 最紧的父组和剩余字节最少的父组不一定相同，优先用逐层扣除保留线后的最小值。
    host.min(free.saturating_sub(reserve))
        .min(p["headroomBytes"].as_u64().unwrap_or(u64::MAX))
}

// 旧版 Worker 没有分级观测，仍检查原有 MemAvailable，但不承担自动迁入。
// 新版的未知或过期样本不可退回旧版逻辑，观察模式和关闭自动处置也不豁免安全线。
pub(crate) fn accepts_load(health: &V, migration: bool, now: f64) -> bool {
    let Some(p) = health.get("memoryPressure") else {
        return !migration;
    };
    (p["stage"] == "normal" || (!migration && p["stage"] == "reclaim"))
        && p["migrating"] != true
        && p["usedPercent"].as_f64().is_some_and(|used| used < 80.)
        && p["availableBytes"].is_u64()
        && p["totalBytes"].as_u64().is_some_and(|total| total > 0)
        && p["observedAt"]
            .as_f64()
            .is_some_and(|at| (now - 15. ..=now + 2.).contains(&at))
        && (!migration || p["hostId"].as_str().is_some_and(|id| !id.is_empty()))
}
