//! 长暂停仅回收本地密封缓存，原代际、保留期和恢复入口保持不变。
use super::*;
use crate::checkpoint::remote;

impl Worker {
    pub(super) async fn archive_idle(&self, age: u64) -> Result<()> {
        let cutoff = now() - age as f64;
        let rows:Vec<(String,String)>=sqlx::query_as("SELECT id,team FROM sessions WHERE node=$1 AND state='paused' AND changed<$2 AND doc ? 'checkpoint_hashes' ORDER BY changed")
            .bind(&self.st.node).bind(cutoff).fetch_all(&self.st.db).await?;
        for (sid, team) in rows {
            let Ok(_lock) = self.guard(&sid).try_lock() else {
                continue;
            };
            let dir = self.e.snapshot(&sid);
            if !dir.join("manifest").exists() {
                continue;
            }
            let s = self.st.get(&team, &sid).await?;
            if s.node != self.st.node
                || s.state != "paused"
                || s.changed >= cutoff
                || s.inflight
                || s.expires <= now()
            {
                continue;
            }
            let hashes = &s.checkpoint_hashes;
            if !hashes["manifest"].is_string()
                || !hashes["work.enc"].is_string()
                || (!s.disk_paused && !hashes["memory.enc"].is_string())
            {
                continue;
            }
            // 先在独立空目录验证远端可完整还原，不能让原缓存命中掩盖缺块。
            self.io(move |_| {
                let stage = tempfile::tempdir_in(dir.parent().unwrap())?;
                remote::fetch(
                    &remote::prefix(&s),
                    &stage.path().join("verify"),
                    &s.checkpoint_hashes,
                )?;
                disk::remove(&dir)
            })
            .await?;
            tracing::info!(%sid,"已归档暂停实例本地缓存");
            break;
        }
        Ok(())
    }
}
