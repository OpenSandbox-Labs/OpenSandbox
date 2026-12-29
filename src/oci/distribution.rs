//! 导入源层 仍使用原目录。只对 Worker 分发副本做回收。
mod peer;
use super::{Artifact, layout, sha};
use crate::{
    model::*,
    store::{Store, Tx, node_id, run_root},
};
use serde_json::Value;
use std::{
    ffi::CString,
    fs, io,
    path::{Path, PathBuf},
};

fn replicas() -> PathBuf {
    run_root().join("worker").join(node_id()).join("oci")
}

impl Artifact {
    pub(super) fn local_root(&self) -> anyhow::Result<PathBuf> {
        let copy = replicas().join(sha(&self.digest)?);
        Ok(if copy.try_exists()? {
            copy
        } else {
            run_root().join("oci")
        })
    }

    fn publish(&self, archive: &[u8], dst: &Path) -> anyhow::Result<()> {
        let repair = dst.symlink_metadata().is_ok();
        let mut parent = replicas();
        if repair {
            parent = parent.join("retired").join(sha(&self.digest)?);
        }
        fs::create_dir_all(&parent)?;
        let stage = tempfile::tempdir_in(parent)?;
        let mut input = archive;
        self.receive_layers(&mut input, stage.path())?;
        anyhow::ensure!(input.is_empty(), "制品归档存在尾随内容");
        let next = stage.path().join("oci");
        // 归档和层同批发布、同批回收。可选缓存写入失败不影响本节点使用已验证的层。
        if std::env::var("OPENSANDBOX_OCI_PEER_EXPORT").as_deref() == Ok("1")
            && crate::artifact::enabled()
            && crate::disk::space(&next)
                .is_ok_and(|(_, free)| free >= MIN_FREE + archive.len() as u64)
        {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let path = next.join("archive");
            if fs::File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .and_then(|mut file| file.write_all(archive))
                .is_err()
            {
                let _ = fs::remove_file(path);
            }
        }
        if !repair {
            fs::rename(next, dst)?;
        } else {
            // 交换后隔离旧树，不能随临时目录递归删除，存量 bind mount 仍引用其 inode。
            let path = |p: &Path| CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            if unsafe {
                libc::renameat2(
                    libc::AT_FDCWD,
                    path(dst).as_ptr(),
                    libc::AT_FDCWD,
                    path(&next).as_ptr(),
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
    let dst = replicas().join(sha(digest)?);
    let mut tx = lock(st).await?;
    // 即使按内容共享本机目录，也必须先检查调用方工作区的当前授权。
    let (source, value): (String, Value) = sqlx::query_as(
        "SELECT node,artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 AND artifact IS NOT NULL FOR SHARE")
        .bind(team).bind(digest).fetch_optional(&mut *tx).await?
        .ok_or_else(|| Fault::conflict("此工作区未发布该应用层或授权已撤回"))?;
    let artifact: Artifact = serde_json::from_value(value.clone())?;
    if artifact.digest != digest {
        return Err(Fault::worker("制品清单摘要不一致"));
    }
    // 授权行锁覆盖签名视图准备过程，撤销后即使缓存仍在也不能重新使用。
    let view = artifact.clone();
    let owner = team.to_owned();
    if tokio::task::spawn_blocking(move || view.view_mounts(&owner))
        .await
        .map_err(|_| Fault::worker("应用层准备中断"))?
        .map_err(|_| Fault::worker("签名应用层校验失败"))?
        .is_some()
    {
        tx.commit().await?;
        return Ok(true);
    }
    // 有远端归档时导入节点也走可回收副本，不能依赖导入时的临时目录。
    let source_local = source == st.node && !crate::artifact::enabled();
    if source_local && layout::mounts_at(&artifact, &run_root().join("oci")).is_err() {
        return Err(Fault::worker("导入节点的受信应用层校验失败"));
    }
    let hit = if dst.symlink_metadata().is_ok() {
        layout::mounts_at(&artifact, &dst).is_ok()
    } else {
        source_local
    };
    if !hit {
        // 单次应用层解包有硬上限，留出执行节点的最低可用空间再开始传输。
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
        .ok_or_else(|| Fault::worker("缺少共享制品，请在导入节点重新导入"))?;
        // 旧记录仍从数据库读取。已有对象指针时必须验证该版本，不能退回空归档。
        if let Some(hash) = hash {
            // 只有当前工作区授权且归档摘要已绑定的版本可以读取 peer。
            archive = if let Some(bytes) = peer::load(digest, &hash).await {
                bytes
            } else {
                let tmp = tempfile::NamedTempFile::new_in(run_root())?;
                crate::artifact::get_limited_async(
                    &super::archive_key(team, &hash),
                    tmp.path(),
                    &hash,
                    peer::LIMIT,
                )
                .await
                .map_err(|_| Fault::worker("应用层归档下载或摘要校验失败"))?;
                fs::read(tmp.path())?
            };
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
    let keep: Vec<String> = sqlx::query_scalar(
        "SELECT digest FROM image_cache_entries WHERE node=$1 AND digest<>''
         UNION SELECT doc #>> '{cfg,artifact,digest}' FROM sessions
         WHERE node=$1 AND state<>'deleted' AND doc #>> '{cfg,artifact,digest}' IS NOT NULL",
    )
    .bind(&st.node)
    .fetch_all(&mut *tx)
    .await?;
    let retired = replicas().join("retired");
    if retired.try_exists()? {
        let live: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT doc #>> '{cfg,artifact,digest}' FROM sessions
             WHERE node=$1 AND state<>'deleted' AND doc #>> '{cfg,artifact,digest}' IS NOT NULL",
        )
        .bind(&st.node)
        .fetch_all(&mut *tx)
        .await?;
        sweep(&retired, &live)?;
    }
    sweep(&replicas(), &keep)?;
    tx.commit().await?;
    Ok(())
}

fn sweep(root: &Path, keep: &[String]) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let digest = format!("sha256:{}", entry.file_name().to_string_lossy());
        if sha(&digest).is_ok() && !keep.contains(&digest) && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}
