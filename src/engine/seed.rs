//! 仅复用未交付的空白内核。缓存缺失不影响会话恢复，普通快照永远不走冷启动回退。
use super::*;
use crate::store::Store;

impl Engine {
    pub(super) fn seed_rule<'a>(&self, s: &'a Session) -> Option<&'a str> {
        let c = &s.cfg;
        let rule = c.warm.as_deref()?;
        // 代理、浏览器及用户初始化可能创建凭据或常驻连接，禁止跨实例克隆。
        (safe_id(rule)
            && rule.starts_with("warm-")
            && !c.build.is_empty()
            // 只复用当前工作区可用的已挂载镜像，种子键还绑定工作区、版本和摘要。
            && ["public", &crate::distribution::scope(&s.team)].iter().any(|scope|
                crate::distribution::is_mounted(scope, &c.image).unwrap_or(false))
            && !c.trial
            && !c.browser
            && !c.desktop
            && c.network["_proxy"] != true
            && c.env.is_empty()
            && c.mounts.is_empty()
            && c.source.is_none()
            && c.artifact.is_none()
            && c.exclusive.is_empty()
            && c.start.is_empty()
            && c.ready.is_empty()
            && c.hooks.init.is_empty()
            && c.hooks.periodic.is_empty())
        .then_some(rule)
    }

    pub fn seed_status(&self, sid: &str) -> V {
        fs::read_to_string(self.bundle(sid).join("warm-seed"))
            .map(V::String)
            .unwrap_or(V::Null)
    }

    pub(super) fn start_seed(&self, s: &Session, rule: &str) -> Result<()> {
        // 拒绝在接管到的旧工作盘上制种；挂载中的实例只能由原生命周期流程处置。
        if disk::xfs::ready(&self.work(&s.id)) {
            return Err(Fault::conflict("预热实例工作盘已被占用"));
        }
        let dir = self.root.join("seeds").join(rule);
        fs::create_dir_all(&dir)?;
        let lock = File::open(&dir)?;
        // 命中时并发还原，未命中只有一位创建者；清理也要取得同一目录的独占锁。
        let cache = dir.join("checkpoint");
        lock.lock_shared()?;
        if !cache.is_dir() {
            lock.unlock()?;
            lock.lock()?;
        }
        let c = &s.cfg;
        let runtime = self.cache.join("runsc").metadata()?;
        let key = digest(serde_json::to_vec(&json!([
            "seed-v1",
            s.team,
            c.template,
            c.build,
            rule,
            c.image,
            c.shape,
            runtime.len(),
            runtime.modified()?
        ]))?);
        let status = if cache.is_dir() {
            let original = cache.metadata()?.modified()?;
            // 每个实例都单独挂载工作盘并认证密文，再让 runsc 恢复到新的容器标识。
            let restored = self.restore_named(s, &cache, &key, 1, true).and_then(|_| {
                // Python 的随机状态也会被检查点复制，交付前重建默认解释器。
                let r = self.rpc(&s.id, &json!({"op":"restart_context","id":"default"}))?;
                if r["context_id"] != "default" {
                    return Err(Fault::worker("预热解释器重置失败"));
                }
                Ok(())
            });
            if restored.is_ok() {
                "restored"
            } else {
                lock.unlock()?;
                lock.lock()?;
                // 另一恢复任务可能已重建缓存，不能误删新代。
                if cache.metadata().and_then(|m| m.modified()).ok() == Some(original) {
                    disk::remove(&cache)?;
                }
                self.delete(&s.id)?;
                self.cold_start(s)?;
                "fallback"
            }
        } else {
            self.cold_start(s)?;
            let stage = tempfile::tempdir_in(&dir)?;
            let state = stage.path().join("state");
            let checkpoint = Checkpoint {
                origin: &key,
                generation: 1,
                image: &c.image,
            };
            let capture = (|| -> Result<()> {
                self.invoke(
                    &[
                        "checkpoint",
                        &format!("--image-path={}", state.display()),
                        &s.id,
                    ],
                    &[],
                    85,
                    false,
                )?;
                let pending = stage.path().join("pending");
                checkpoint.save(&pending, &self.work(&s.id), Some(&state))?;
                fs::rename(pending, &cache)?;
                Ok(())
            })();
            // 首个实例也重新挂载空白工作盘。捕获或恢复失败时不交付半初始化客体。
            self.delete(&s.id)?;
            if capture.is_ok() && self.restore_named(s, &cache, &key, 1, true).is_ok() {
                "built"
            } else {
                if capture.is_ok() {
                    self.delete(&s.id)?;
                }
                disk::remove(&cache)?;
                self.cold_start(s)?;
                "fallback"
            }
        };
        fs::write(self.bundle(&s.id).join("warm-seed"), status)?;
        Ok(())
    }

    pub async fn prune_seeds(&self, st: &Store) -> Result<()> {
        let base = self.root.join("seeds");
        if !base.is_dir() {
            return Ok(());
        }
        // 先固定待清理目录，再查规则，避免误删查询期间刚创建的规则。
        let entries = fs::read_dir(base)?.collect::<std::io::Result<Vec<_>>>()?;
        if entries.is_empty() {
            return Ok(());
        }
        let rules: Vec<String> = sqlx::query_scalar(
            "SELECT data->'prewarm'->>'id' FROM objects WHERE kind='template'
             AND data->>'status'='ready' AND data->'prewarm'->>'id' IS NOT NULL",
        )
        .fetch_all(&st.db)
        .await?;
        for item in entries {
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with("warm-")
                && !rules.contains(&name)
                && let Ok(lock) = File::open(item.path())
                && lock.try_lock().is_ok()
            {
                disk::remove(&item.path())?;
            }
        }
        Ok(())
    }
}
