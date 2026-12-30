//! 管理员按工作区批准应用清单。只有可信发布机可以读取导入源并发布签名视图。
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
pub use distribution::ensure_local;
mod layout;
mod pack;
mod views;
pub use pack::pack;

use crate::{
    gateway::Call,
    model::*,
    store::{Store, Tx, audit_tx},
};
use anyhow::{Context, ensure};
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

pub async fn publish(args: &[String]) -> anyhow::Result<()> {
    let (team, manifest, source) = match args {
        [op, team, manifest, path] if op == "oci-import" => (team, manifest, Some(path)),
        [op, team, manifest] if op == "oci-migrate" => (team, manifest, None),
        _ => anyhow::bail!(
            "用法：opensandbox oci-import 工作区ID sha256:清单摘要 绝对目录 或 oci-migrate 工作区ID sha256:清单摘要"
        ),
    };
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "仅本机管理员可导入应用制品"
    );
    ensure!(
        crate::distribution::publisher(),
        "请在配置了签名私钥的发布机上导入应用制品"
    );
    sha(manifest)?;
    let st = Store::connect(false).await?;
    let mut tx = st.db.begin().await?;
    // 授权行上锁后才读取本地布局或旧归档。签名身份属于发布机，不要求它是原导入节点或 Worker。
    let existing: Option<V> = sqlx::query_scalar(
        "SELECT artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 FOR UPDATE",
    )
    .bind(team)
    .bind(manifest)
    .fetch_optional(&mut *tx)
    .await?
    .context("此工作区和摘要未获批准")?;
    let run = crate::store::run_root();
    std::fs::create_dir_all(&run)?;
    let stage = tempfile::tempdir_in(run)?;
    let (artifact, action) = if let Some(path) = source {
        (
            layout::import(path.as_ref(), manifest, stage.path())?,
            "artifact.import",
        )
    } else {
        let old = existing.as_ref().context("该应用制品尚未导入")?;
        (
            distribution::migrate(&mut tx, team, manifest, old, stage.path()).await?,
            "artifact.migrate",
        )
    };
    let descriptor = json!(artifact);
    ensure!(
        existing.is_none_or(|v| v == descriptor),
        "已发布的同摘要应用制品不可替换"
    );
    // 只有签名和完整内容包回读校验通过才发布。迁移不改写旧会话描述，也不清理原归档。
    let (scope, image) = artifact.publish_view(team, stage).await?;
    sqlx::query("UPDATE oci_artifacts SET artifact=$3 WHERE team=$1 AND digest=$2")
        .bind(team)
        .bind(manifest)
        .bind(&descriptor)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO audit(ts,team,actor,action,target,detail,rid) VALUES($1,$2,'local-root',$3,$4,$5,$6)")
        .bind(now()).bind(team).bind(action).bind(manifest).bind(&image).bind(id("oci")).execute(&mut *tx).await?;
    tx.commit().await?;
    println!(
        "{}",
        json!({"team":team,"artifact":descriptor,"scope":scope,"image":image})
    );
    Ok(())
}

// 构建、回滚、快照克隆和分配实例都按工作区回查授权，绝不从请求接收层路径。
pub async fn lookup(tx: &mut Tx<'_>, team: &str, digest: &V) -> Result<Option<Artifact>> {
    if digest.is_null() {
        return Ok(None);
    }
    let value = digest.as_str().ok_or_else(|| Fault::bad("应用摘要无效"))?;
    sha(value)?;
    let descriptor: V = sqlx::query_scalar(
        "SELECT artifact FROM oci_artifacts WHERE team=$1 AND digest=$2 AND artifact IS NOT NULL FOR SHARE",
    )
    .bind(team)
    .bind(value)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fault::conflict("此工作区未发布该应用制品或授权已撤回"))?;
    let artifact: Artifact = serde_json::from_value(descriptor)?;
    if artifact.digest != value {
        return Err(Fault::conflict("应用制品清单摘要不一致"));
    }
    Ok(Some(artifact))
}

pub async fn authorize(tx: &mut Tx<'_>, team: &str, cfg: &Config, expected: &V) -> Result<()> {
    let digest = cfg.artifact.as_ref().map(|a| a.digest.as_str());
    if !expected.is_null() && digest.is_none_or(|d| expected != d) {
        return Err(Fault::conflict("模板应用摘要与指定摘要不一致"));
    }
    if let Some(digest) = digest
        && lookup(tx, team, &json!(digest)).await? != cfg.artifact
    {
        return Err(Fault::conflict("模板应用制品与发布记录不一致"));
    }
    Ok(())
}

impl Artifact {
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn mounts(&self, team: &str) -> Result<Vec<V>> {
        // 已交付会话恢复只认自身固定的签名描述。撤权不破坏这些会话，也不能借用任何本机旧目录。
        self.view_mounts(team)
            .map_err(|_| Fault::worker("签名应用制品缺失或校验失败"))
    }
}
pub(crate) use import::scan_import;
