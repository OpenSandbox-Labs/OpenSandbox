//! Worker 只接受签名文件视图。旧归档的读取权限仅用于发布机显式迁移。
use super::{Artifact, layout, lookup};
use crate::{
    distribution,
    model::{Fault, Result, digest},
    store::{Store, Tx, run_root},
};
use anyhow::{Context, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub async fn ensure_local(st: &Store, team: &str, manifest: &str) -> Result<bool> {
    let mut tx = st.db.begin().await?;
    // 行锁覆盖签名视图准备。即使本机已挂载，撤权后的预热和新建也不能使用缓存。
    let artifact = lookup(&mut tx, team, &json!(manifest))
        .await?
        .ok_or_else(Fault::absent)?;
    let owner = team.to_owned();
    let hit = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let (scope, image) = artifact.distribution_key(&owner);
        let hit = distribution::is_mounted(&scope, &image)?;
        artifact.view_mounts(&owner)?;
        Ok(hit)
    })
    .await
    .map_err(|_| Fault::worker("应用制品准备中断"))?
    .map_err(|_| Fault::worker("签名应用制品缺失或校验失败，请由发布机导入或迁移"))?;
    tx.commit().await?;
    Ok(hit)
}

pub(super) async fn migrate(
    tx: &mut Tx<'_>,
    team: &str,
    manifest: &str,
    descriptor: &Value,
    stage: &Path,
) -> anyhow::Result<Artifact> {
    let artifact: Artifact = serde_json::from_value(descriptor.clone())?;
    ensure!(artifact.digest == manifest, "工作区制品清单摘要不一致");
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('image_blobs') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    ensure!(
        exists,
        "没有旧版应用制品归档，请使用 oci-import 导入原始布局"
    );
    // 只加载同工作区且与原发布描述完全一致的归档。不能用其他工作区的相同摘要补齐。
    let (mut data, hash): (Vec<u8>, Option<String>) = sqlx::query_as(
        "SELECT archive,archive_sha FROM image_blobs WHERE team=$1 AND digest=$2 AND artifact=$3 FOR SHARE",
    )
    .bind(team)
    .bind(manifest)
    .bind(descriptor)
    .fetch_optional(&mut **tx)
    .await?
    .context("没有匹配的旧版归档，请使用 oci-import 导入原始布局")?;
    if let Some(hash) = hash {
        distribution::check_digest(&hash)?;
        let tmp = tempfile::NamedTempFile::new_in(run_root())?;
        crate::artifact::get_limited_async(
            &format!("oci/{}/{hash}", digest(team)),
            tmp.path(),
            &hash,
            2 * layout::LIMIT + 8,
        )
        .await?;
        data = std::fs::read(tmp.path())?;
    }
    artifact.unpack_archive(&data, stage)?;
    Ok(artifact)
}
