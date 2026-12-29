//! 未启用签名视图时，每台 Worker 按工作区和完整清单保存、校验和回收应用副本。
use super::{Artifact, layout, sha};
use crate::{
    model::*,
    store::{Store, Tx, node_id, run_root},
};
use serde_json::Value;
use std::{
    collections::HashSet,
    ffi::CString,
    fs, io,
    path::{Path, PathBuf},
};

fn replicas() -> PathBuf {
    run_root().join("worker").join(node_id()).join("oci")
}

fn replica_key(team: &str, manifest: &str) -> String {
    // 工作区 ID 和清单均不含 NUL。相同清单授权给不同工作区时也不共用实体目录。
    digest(format!("{team}\0{manifest}"))
}

impl Artifact {
    pub(super) fn local_mounts(&self, team: &str, legacy: bool) -> anyhow::Result<Vec<Value>> {
        let copy = replicas().join(replica_key(team, &self.digest));
        // 只有升级前已交付的实例唤醒时可能缺少私有副本。旧挂载只能只读校验，
        // 新建、快照克隆和预热必须使用当前授权下准备的副本。
        if legacy
            && copy
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            let old = replicas().join(sha(&self.digest)?);
            let root = if old.try_exists()? {
                old
            } else {
                run_root().join("oci")
            };
            return layout::mounts_at(self, &root, true);
        }
        layout::mounts_at(self, &copy, false)
    }

    fn publish(&self, archive: &[u8], dst: &Path) -> anyhow::Result<()> {
        let repair = dst.symlink_metadata().is_ok();
        let mut parent = replicas();
        if repair {
            parent = parent.join("retired").join(dst.file_name().unwrap());
        }
        fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(parent)?;
        self.unpack_archive(archive, stage.path())?;
        if !repair {
            fs::rename(stage.path(), dst)?;
        } else {
            // 交换后隔离旧树，不能随临时目录递归删除，存量 bind mount 仍引用其 inode。
            let path = |p: &Path| CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            if unsafe {
                libc::renameat2(
                    libc::AT_FDCWD,
                    path(dst).as_ptr(),
                    libc::AT_FDCWD,
                    path(stage.path()).as_ptr(),
                    libc::RENAME_EXCHANGE,
                )
            } != 0
            {
                return Err(io::Error::last_os_error().into());
            }
            let _ = stage.keep();
        }
        Ok(())
    }
}

// 同一节点的拉取与清理共用事务锁，跨进程也不会在校验和发布之间删除目录。
async fn lock(st: &Store) -> Result<Tx<'_>> {
    let mut tx = st.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,73))")
        .bind(&st.node)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn ensure_local(st: &Store, team: &str, digest: &str) -> Result<bool> {
    sha(digest)?;
    let dst = replicas().join(replica_key(team, digest));
    let mut tx = lock(st).await?;
    // 本机命中也必须先检查调用方工作区的当前授权。
    let value: Value = sqlx::query_scalar(
        "SELECT artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 AND artifact IS NOT NULL FOR SHARE")
        .bind(team).bind(digest).fetch_optional(&mut *tx).await?
        .ok_or_else(|| Fault::conflict("此工作区未发布该应用制品或授权已撤回"))?;
    let artifact: Artifact = serde_json::from_value(value.clone())?;
    if artifact.digest != digest {
        return Err(Fault::worker("制品清单摘要不一致"));
    }
    // 授权行锁覆盖签名视图准备过程，撤销后即使缓存仍在也不能重新使用。
    let view = artifact.clone();
    let owner = team.to_owned();
    if tokio::task::spawn_blocking(move || view.view_mounts(&owner))
        .await
        .map_err(|_| Fault::worker("应用制品准备中断"))?
        .map_err(|_| Fault::worker("签名应用制品校验失败"))?
        .is_some()
    {
        tx.commit().await?;
        return Ok(true);
    }
    let hit = layout::mounts_at(&artifact, &dst, false).is_ok();
    if !hit {
        // 单次应用制品解包有硬上限，留出执行节点的最低可用空间再开始传输。
        if crate::disk::space(&run_root())?.1 < MIN_FREE + 2 * layout::LIMIT {
            return Err(Fault::capacity());
        }
        let (mut archive, hash): (Vec<u8>, Option<String>) = sqlx::query_as(
            "SELECT archive,archive_sha FROM image_blobs WHERE team=$1 AND digest=$2 AND artifact=$3",
        )
        .bind(team)
        .bind(digest)
        .bind(value)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fault::worker("缺少工作区制品归档，请在导入节点重新导入"))?;
        // 归档要么在数据库内，要么由当前工作区的对象指针指定，不能从其他节点旁路读取。
        if let Some(hash) = hash {
            let tmp = tempfile::NamedTempFile::new_in(run_root())?;
            crate::artifact::get_limited_async(
                &super::archive_key(team, &hash),
                tmp.path(),
                &hash,
                2 * layout::LIMIT + 8,
            )
            .await
            .map_err(|_| Fault::worker("应用制品归档下载或摘要校验失败"))?;
            archive = fs::read(tmp.path())?;
        }
        artifact
            .publish(&archive, &dst)
            .map_err(|_| Fault::worker("制品副本校验或发布失败"))?;
    }
    tx.commit().await?;
    Ok(hit)
}

pub async fn evict(st: &Store) -> Result<()> {
    if !replicas().try_exists()? {
        return Ok(());
    }
    let mut tx = lock(st).await?;
    let refs: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT team,digest,false FROM image_cache_entries WHERE node=$1 AND digest<>''
         UNION SELECT team,doc #>> '{cfg,artifact,digest}',true FROM sessions
         WHERE node=$1 AND state<>'deleted' AND doc #>> '{cfg,artifact,digest}' IS NOT NULL",
    )
    .bind(&st.node)
    .fetch_all(&mut *tx)
    .await?;
    let mut live = HashSet::new();
    let mut keep = HashSet::new();
    for (team, manifest, active) in refs {
        let key = replica_key(&team, &manifest);
        if active {
            live.insert(key);
            // 旧版 Worker 使用清单摘要作为目录名，存量会话清退后才能删除。
            live.insert(sha(&manifest)?.to_owned());
        } else {
            keep.insert(key);
        }
    }
    let retired = replicas().join("retired");
    if retired.try_exists()? {
        sweep(&retired, &live)?;
    }
    keep.extend(live);
    sweep(&replicas(), &keep)?;
    tx.commit().await?;
    Ok(())
}

fn sweep(root: &Path, keep: &HashSet<String>) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let key = name.to_string_lossy();
        if crate::distribution::check_digest(&key).is_ok()
            && !keep.contains(key.as_ref())
            && entry.file_type()?.is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}
