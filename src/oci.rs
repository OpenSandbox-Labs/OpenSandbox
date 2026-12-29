//! 管理员只批准某个工作区使用指定清单。读取本机文件必须另由执行节点的管理员完成。
mod import;
mod rootfs;
pub use import::template_import;
pub(crate) fn verify_image(root: &std::path::Path, id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        import::validate(root, layout::architecture())? == id,
        "OCI 模板与指定摘要不符"
    );
    Ok(())
}
mod distribution;
pub use distribution::{ensure_local, evict};
mod layout;
mod pack;
mod views;
pub use pack::pack;

use crate::{
    gateway::Call,
    model::*,
    store::{Store, Tx, audit_tx},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    digest: String,
    layers: Vec<Layer>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Layer {
    role: String,
    digest: String,
    diff_id: String,
    tree_digest: String,
    size: u64,
}

fn sha(value: &str) -> Result<&str> {
    value
        .strip_prefix("sha256:")
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
        .ok_or_else(|| Fault::bad("请提供完整小写 SHA-256 摘要"))
}

pub async fn manage(c: &Call, b: &V) -> Result<V> {
    c.user.root()?;
    let team = label(b, "team", 80)?;
    let digest = label(b, "digest", 71)?;
    sha(digest)?;
    let mut tx = c.st.db.begin().await?;
    let action = if c.method == "POST" {
        let name = label(b, "name", 64)?;
        sqlx::query("INSERT INTO oci_artifacts(team,digest,name) SELECT id,$2,$3 FROM teams WHERE id=$1 RETURNING digest")
            .bind(team).bind(digest).bind(name).fetch_one(&mut *tx).await?;
        "artifact.approve"
    } else {
        // 只撤回新增授权。已交付实例持有自己的只读挂载，不能在这里删除共享内容。
        sqlx::query("DELETE FROM oci_artifacts WHERE team=$1 AND digest=$2 RETURNING digest")
            .bind(team)
            .bind(digest)
            .fetch_one(&mut *tx)
            .await?;
        "artifact.revoke"
    };
    audit_tx(&mut tx, &c.user, action, digest, team, &c.rid).await?;
    tx.commit().await?;
    Ok(json!({"team":team,"digest":digest,"approved":c.method=="POST"}))
}

pub async fn list(c: &Call) -> Result<V> {
    let rows:Vec<V>=sqlx::query_scalar("SELECT artifact||jsonb_build_object('name',name) FROM oci_artifacts WHERE team=$1 AND artifact IS NOT NULL ORDER BY name,digest")
        .bind(&c.user.team).fetch_all(&c.st.db).await?;
    Ok(json!(rows))
}

fn archive_key(team: &str, hash: &str) -> String {
    format!("oci/{}/{hash}", digest(team))
}

pub async fn import(args: &[String]) -> anyhow::Result<()> {
    let [team, digest, layout] = args else {
        anyhow::bail!("用法：opensandbox oci-import 工作区ID sha256:清单摘要 绝对目录")
    };
    anyhow::ensure!(unsafe { libc::geteuid() } == 0, "仅本机管理员可导入 OCI");
    sha(digest)?;
    let st = Store::connect(false).await?;
    let mut tx = st.db.begin().await?;
    // 授权行上锁后才读取本地布局。相同摘要只能绑定一个实际供应节点。
    let existing:Option<V>=sqlx::query_scalar("SELECT artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 AND (node IS NULL OR node=$3) FOR UPDATE")
        .bind(team).bind(digest).bind(&st.node).fetch_optional(&mut *tx).await?
        .ok_or_else(||anyhow::anyhow!("此工作区和摘要未获批准，或已绑定其他节点"))?;
    // 只在本次导入的私有目录解包。跨版本共享由签名视图按文件内容处理。
    let run = crate::store::run_root();
    std::fs::create_dir_all(&run)?;
    let stage = tempfile::tempdir_in(&run)?;
    let (artifact, mut archive) = layout::import(layout.as_ref(), digest, stage.path())?;
    let descriptor = json!(artifact);
    anyhow::ensure!(
        existing.is_none_or(|v| v == descriptor),
        "已发布的同摘要应用制品不可替换"
    );
    artifact.publish_view(team, stage).await?;
    let artifact = descriptor;
    // 先上传工作区内不可变的完整归档，再随授权事务发布指针。
    let archive_sha = if crate::artifact::enabled() {
        let hash = crate::model::digest(&archive);
        let tmp = tempfile::NamedTempFile::new_in(&run)?;
        std::fs::write(tmp.path(), &archive)?;
        archive.clear();
        let uploaded = crate::artifact::put_async(&archive_key(team, &hash), tmp.path()).await?;
        anyhow::ensure!(uploaded == hash, "应用制品上传摘要不一致");
        Some(hash)
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO image_blobs(team,digest,artifact,archive,archive_sha) VALUES($1,$2,$3,$4,$5)
        ON CONFLICT(team,digest) DO UPDATE SET archive=excluded.archive,archive_sha=excluded.archive_sha
        WHERE image_blobs.artifact=excluded.artifact RETURNING digest",
    )
    .bind(team)
    .bind(digest)
    .bind(&artifact)
    .bind(archive)
    .bind(&archive_sha)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE oci_artifacts SET node=$3,artifact=$4 WHERE team=$1 AND digest=$2")
        .bind(team)
        .bind(digest)
        .bind(&st.node)
        .bind(&artifact)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO audit(ts,team,actor,action,target,detail,rid) VALUES($1,$2,'local-root','artifact.import',$3,$4,$5)")
        .bind(now()).bind(team).bind(digest).bind(&st.node).bind(id("oci")).execute(&mut *tx).await?;
    tx.commit().await?;
    println!(
        "{}",
        json!({"team":team,"artifact":artifact,"archiveSha":archive_sha})
    );
    Ok(())
}

// 构建、回滚、快照克隆和分配实例都按 Team 回查授权，绝不从请求接收层路径。
pub async fn lookup(
    tx: &mut Tx<'_>,
    team: &str,
    digest: &V,
) -> Result<(Option<String>, Option<Artifact>)> {
    if digest.is_null() {
        return Ok((None, None));
    }
    let value = digest.as_str().ok_or_else(|| Fault::bad("应用摘要无效"))?;
    sha(value)?;
    let (node,artifact):(String,V)=sqlx::query_as("SELECT node,artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 AND artifact IS NOT NULL FOR SHARE")
        .bind(team).bind(value).fetch_optional(&mut **tx).await?
        .ok_or_else(||Fault::conflict("此工作区未发布该应用制品或授权已撤回"))?;
    Ok((Some(node), Some(serde_json::from_value(artifact)?)))
}

pub async fn pin(
    tx: &mut Tx<'_>,
    team: &str,
    cfg: &Config,
    expected: &V,
) -> Result<Option<String>> {
    let digest = cfg.artifact.as_ref().map(|a| a.digest.as_str());
    if !expected.is_null() && digest.is_none_or(|d| expected != d) {
        return Err(Fault::conflict("模板应用摘要与指定摘要不一致"));
    }
    if digest.is_none() {
        return Ok(None);
    }
    let (node, artifact) = lookup(tx, team, &json!(digest)).await?;
    if artifact != cfg.artifact {
        return Err(Fault::conflict("模板应用制品与发布记录不一致"));
    }
    // 旧版导入只有源节点可用。共享归档存在后才解除硬绑定，卷与快照依旧锁定原节点。
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM image_blobs WHERE team=$1 AND digest=$2)",
    )
    .bind(team)
    .bind(digest)
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(None);
    }
    Ok(node)
}

impl Artifact {
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn mounts(&self, team: &str, resuming: bool, bundle: &std::path::Path) -> Result<Vec<V>> {
        // 只允许升级前创建的实例唤醒时识别旧挂载。新版副本丢失不能被误判为旧实例。
        let scoped = bundle.join("artifact-scoped-v1");
        if !resuming {
            std::fs::File::create(&scoped)?;
        }
        if let Some(mounts) = self
            .view_mounts(team)
            .map_err(|_| Fault::worker("签名应用制品校验失败"))?
        {
            return Ok(mounts);
        }
        self.local_mounts(team, resuming && !scoped.try_exists()?)
            .map_err(|_| Fault::worker("节点缺少受信应用制品或只读内容校验失败"))
    }
}
pub(crate) use import::scan_import;
