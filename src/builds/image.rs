//! 镜像构建与旧版本迁移。执行节点只读授权域内的签名文件视图。
use crate::{
    artifact, distribution,
    model::{Config, Fault},
    store::home,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn remote() -> bool {
    artifact::enabled()
}

// 只有受信任的发布机可以把 OCI 输入转换为可执行模板。解包目录不进入运行缓存。
pub(crate) fn publish_layout(layout: &Path, domain: &str, id: &str) -> Result<()> {
    distribution::check_scope(domain)?;
    distribution::check_digest(id)?;
    ensure!(distribution::publisher(), "未授权的镜像发布节点");
    crate::oci::verify_image(layout, id)?;
    let tmp = tempfile::tempdir()?;
    let bundle = tmp.path().join("bundle");
    ensure!(
        Command::new("umoci")
            .args([
                "unpack",
                "--image",
                &format!("{}:runtime", layout.display())
            ])
            .arg(&bundle)
            .status()?
            .success(),
        "umoci 解包失败"
    );
    distribution::publish(domain, id, &bundle.join("rootfs"))
}

// 只有安装包提供的内置指针允许自动发布为 public。私有模板必须由导入流程决定所属域。
fn builtins() -> Result<Vec<String>> {
    let cache = home().join(".cache");
    let id = fs::read_to_string(cache.join("image"))?.trim().to_owned();
    distribution::check_digest(&id)?;
    let desktop = cache.join("desktop").join(&id);
    let mut ids = vec![id];
    if desktop.try_exists()? {
        let id = fs::read_to_string(desktop)?.trim().to_owned();
        distribution::check_digest(&id)?;
        ids.push(id);
    }
    Ok(ids)
}

pub(crate) fn builtin(id: &str) -> Result<bool> {
    if !home().join(".cache/image").try_exists()? {
        return Ok(false);
    }
    Ok(builtins()?.iter().any(|b| b == id))
}

pub fn bootstrap() -> Result<()> {
    for id in builtins()? {
        bootstrap_image(&id)?;
    }
    Ok(())
}

pub(crate) fn bootstrap_image(id: &str) -> Result<PathBuf> {
    if let Some(root) = distribution::prepare("public", id)? {
        // 发布机切换到新桶后补传已有签名包。源站暂不可达时仍允许本地完整缓存启动。
        if remote()
            && distribution::publisher()
            && matches!(
                artifact::exists(&format!("distribution/v2/public/manifests/{id}.json")),
                Ok(false)
            )
        {
            distribution::republish("public", id)?;
        }
        return Ok(root);
    }
    ensure!(
        distribution::publisher() && builtin(id)?,
        "缺少已签名的内置镜像 {id}，请先在发布机初始化"
    );
    let layout = home().join(".cache/oci").join(id);
    publish_layout(&layout, "public", id).with_context(|| format!("无法发布内置镜像 {id}"))?;
    distribution::public_root(id)
}

pub async fn prefetch(team: String, id: String) -> bool {
    tokio::task::spawn_blocking(move || distribution::runtime(&team, &id))
        .await
        .is_ok_and(|r| r.is_ok())
}

// 试跑只验证执行行为。构建号独立记录配置修订，启动命令变化不产生新的文件内容。
pub fn resolve(c: &Config, team: &str) -> crate::model::Result<()> {
    distribution::runtime(team, &c.image)
        .map(|_| ())
        .map_err(|e| {
            tracing::warn!(image=%c.image,error=%e,"模板准备失败");
            Fault::worker("无法挂载签名模板，请检查发布或迁移状态")
        })
}

// 迁移只能从管理员指定的原始清单重建，不能信任解包缓存，更不能从启动或恢复路径触发。
pub(crate) fn migrate(domain: &str, id: &str) -> Result<()> {
    ensure!(distribution::publisher(), "未授权的镜像发布节点");
    if distribution::verify(domain, id)?.is_some() {
        if remote() && !artifact::exists(&format!("distribution/v2/{domain}/manifests/{id}.json"))?
        {
            distribution::republish(domain, id)?;
        }
        return Ok(());
    }
    let local = home().join(".cache/oci").join(id);
    if local.try_exists()? {
        return publish_layout(&local, domain, id);
    }
    ensure!(
        remote(),
        "未找到原始 OCI 清单，请提供原构建输入或配置旧对象存储"
    );
    let layout = tempfile::tempdir()?;
    pull_legacy(layout.path(), id)?;
    publish_layout(layout.path(), domain, id)
}

fn descriptor(d: &Value) -> Result<&str> {
    let hash = d["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("缺少 OCI 摘要")?;
    distribution::check_digest(hash)?;
    Ok(hash)
}

fn pull_legacy(layout: &Path, id: &str) -> Result<()> {
    let blobs = layout.join("blobs/sha256");
    fs::create_dir_all(&blobs)?;
    let path = blobs.join(id);
    let mut prefix = format!("oci/images/{id}/blobs/sha256");
    // 旧版快照仍可能指向升级前的清单。仅在新清单不存在时读旧格式，禁止逐层混用。
    if !artifact::exists(&format!("{prefix}/{id}"))? {
        prefix = "oci/blobs/sha256".into();
    }
    artifact::get_bounded(&format!("{prefix}/{id}"), &path, id, 4 << 20)?;
    let manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let layers = manifest["layers"].as_array().context("缺少 OCI 层")?;
    for child in layers.iter().chain([&manifest["config"]]) {
        let hash = descriptor(child)?;
        let size = child["size"].as_u64().context("缺少 OCI 对象大小")?;
        let dest = blobs.join(hash);
        // 同一份清单可以多次引用一个对象，临时目录由本次下载独占。
        if !dest.try_exists()? {
            artifact::get_bounded(&format!("{prefix}/{hash}"), &dest, hash, size)?;
        }
        ensure!(dest.metadata()?.len() == size, "OCI 对象大小不符");
    }
    // 索引只指向已验证的指定清单，不能让桶内可变标签决定实际执行的版本。
    fs::write(
        layout.join("oci-layout"),
        br#"{"imageLayoutVersion":"1.0.0"}"#,
    )?;
    fs::write(
        layout.join("index.json"),
        serde_json::to_vec(&json!({"schemaVersion":2,"manifests":[{
            "mediaType":"application/vnd.oci.image.manifest.v1+json","digest":format!("sha256:{id}"),
            "size":path.metadata()?.len(),"annotations":{"org.opencontainers.image.ref.name":"runtime"}
        }]}))?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_descriptors_must_be_sha256() {
        for digest in ["sha256:../other", "sha256:aaa", "md5:abc"] {
            assert!(descriptor(&json!({"digest":digest})).is_err());
        }
        let hash = "a".repeat(64);
        assert_eq!(
            descriptor(&json!({"digest":format!("sha256:{hash}")})).unwrap(),
            hash
        );
    }
}
