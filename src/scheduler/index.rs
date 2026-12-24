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

// PSI 在 60% 以下保留配置额度，达到 90% 时仅保留物理容量，不驱逐已有实例。
pub fn adaptive(config: &V, pressure: f64) -> V {
    let keep = ((90. - pressure) / 30.).clamp(0., 1.);
    let mut ratios = config.clone();
    for key in ["cpu", "memory", "disk"] {
        let cap = config[key].as_f64().unwrap_or(1.);
        ratios[key] = json!(1. + (cap - 1.) * keep);
    }
    ratios
}
