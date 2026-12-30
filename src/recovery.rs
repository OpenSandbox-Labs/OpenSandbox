//! 历史恢复点只保存已密封制品的引用，仍由原会话的密钥域和清单验证归属。
use crate::{model::*, worker::Worker};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Point {
    pub at: f64,
    #[serde(default)]
    pub selected: bool,
    pub generation: u64,
    pub hashes: V,
    pub size: u64,
    pub shape: V,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_digest: Option<String>,
}

impl Session {
    fn mount_digest(&self) -> Option<String> {
        // 检查点不保存卷数据。热挂载变化后旧内存可能仍持有原文件句柄，禁止用另一组卷恢复。
        (!self.cfg.mounts.is_empty()).then(|| digest(json!(self.cfg.mounts).to_string()))
    }
    pub fn portable(&self) -> bool {
        crate::builds::image::remote()
            && self.cfg.pool.is_some()
            && self.cfg.mounts.iter().all(|m| m.shared)
            && self.cfg.source.is_none()
            && !self.cfg.exclusive.starts_with("subtask:")
            && self.cfg.artifact.is_none()
            && !self.cfg.trial
            && self.cfg.warm.is_none()
    }
    pub fn checkpoint_due(&self) -> bool {
        let Some(interval) = std::env::var("OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v >= 30)
        else {
            return false;
        };
        self.state == "running"
            && !self.light_sleep
            && !self.inflight
            && self.portable()
            && now() - self.points.last().map_or(self.created, |p| p.at) >= interval as f64
    }
    pub fn select_point(&mut self, at: f64) -> Result<()> {
        let p = self
            .points
            .iter()
            .rev()
            .find(|p| p.at <= at)
            .ok_or_else(|| Fault::conflict("该时间之前没有保留的检查点"))?;
        if p.shape != self.cfg.shape.value()
            || p.mount_digest != self.mount_digest()
            || !self.portable()
        {
            return Err(Fault::conflict("检查点与当前规格或挂载不兼容"));
        }
        // 清单认证绑定旧代次。恢复成功后越过原最高代，避免旧令牌或缓存再次命中。
        self.generation_floor = self.generation_floor.max(self.generation);
        self.generation = p.generation;
        self.checkpoint_hashes = p.hashes.clone();
        self.size = p.size;
        // PITR 后仍可显式选择其他时间点，自动接管只能恢复当前时间线。
        for point in &mut self.points {
            point.selected = point.generation == self.generation;
        }
        self.disk_paused = false;
        self.light_sleep = false;
        Ok(())
    }
}
impl Worker {
    pub async fn capture_point(&self, s: &mut Session, rid: &str) -> Result<()> {
        if !s.portable()
            || s.light_sleep
            || s.state != "running"
            || s.inflight
            || crate::checkpoint::domain()?.is_none()
        {
            return Err(Fault::conflict(
                "需要可迁移的运行实例、共享制品和恢复密钥域",
            ));
        }
        let id = s.id.clone();
        if Self::guest_result(self.io(move |e| e.rpc(&id, &json!({"op":"busy"}))).await?)?["busy"]
            == true
        {
            return Err(Fault::conflict("后台作业运行中，推迟检查点"));
        }
        let at = now();
        self.pause(s, "periodic_checkpoint", rid, false).await?;
        for p in &mut s.points {
            p.selected = false;
        }
        s.points.push(Point {
            at,
            selected: true,
            generation: s.generation,
            hashes: s.checkpoint_hashes.clone(),
            size: s.size,
            shape: s.cfg.shape.value(),
            mount_digest: s.mount_digest(),
        });
        // 被淘汰的代次通过原有可重试清理字段回收。成功恢复前保留当前检查点。
        if s.points.len() > 3 {
            s.checkpoint_gc = Some(s.points.remove(0).generation);
        }
        self.st
            .save(s, "paused", "checkpoint_retained", rid, 0)
            .await?;
        crate::scheduler::change(
            &self.st,
            s,
            crate::scheduler::Change::Wake,
            s.cfg.shape,
            rid,
        )
        .await?;
        self.restore(s, "checkpoint_resume", rid, None, std::time::Instant::now())
            .await
    }
}

// 只接管空闲运行实例，不重放结果未知的客户请求。多副本竞争由节点任期锁与会话 CAS 裁决。
pub async fn recover_offline(st: &crate::store::Store) -> Result<()> {
    let rows:Vec<(String,String,String)>=sqlx::query_as("SELECT s.team,s.id,s.node FROM sessions s JOIN nodes n ON n.id=s.node WHERE n.heartbeat<=$1 AND s.state='running' AND s.doc ? 'points' AND NOT (s.doc->>'inflight')::bool ORDER BY random() LIMIT 8")
    .bind(now()-15.).fetch_all(&st.db).await?;
    for (team, sid, node) in rows {
        let j = crate::worker::Job::new(&team, &sid, "connect", V::Null, "worker_loss");
        if let Ok(endpoint) = crate::scheduler::relocate(st, &j, &node, None, true).await {
            j.send(st, endpoint).await?;
        }
    }
    Ok(())
}
