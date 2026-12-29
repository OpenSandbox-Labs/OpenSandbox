//! 只接收调度器已授权的清单摘要。镜像由 umoci 构建和解包，租户命令不进入宿主 shell。
#[path = "incremental.rs"]
mod incremental;
#[path = "lazy.rs"]
mod lazy;

use crate::{
    artifact,
    model::{Config, Fault},
    store::home,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

pub fn remote() -> bool {
    artifact::enabled()
}

fn sha(id: &str) -> Result<&str> {
    ensure!(
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "镜像摘要无效"
    );
    Ok(id)
}

fn descriptor(d: &Value) -> Result<&str> {
    sha(d["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("缺少 OCI 摘要")?)
}

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn key(id: &str) -> String {
    format!("oci/blobs/sha256/{id}")
}

fn children(manifest: &Value) -> Result<Vec<&str>> {
    let layers = manifest["layers"].as_array().context("缺少 OCI 层")?;
    layers
        .iter()
        .chain([&manifest["config"]])
        .map(descriptor)
        .collect()
}

fn umoci(layout: &Path, op: &str, args: &[&str]) -> Result<()> {
    ensure!(
        Command::new("umoci")
            .args([op, "--image", &format!("{}:runtime", layout.display())])
            .args(args)
            .status()?
            .success(),
        "umoci {op} 失败"
    );
    Ok(())
}

fn publish(layout: &Path, id: &str) -> Result<()> {
    let blobs = layout.join("blobs/sha256");
    let manifest = read(&blobs.join(id))?;
    // 清单最后发布，避免其他执行节点拉取到只上传了一部分的镜像。
    for hash in children(&manifest)?.into_iter().chain([id]) {
        if !artifact::exists(&key(hash))? {
            ensure!(
                artifact::put(&key(hash), &blobs.join(hash))? == hash,
                "镜像内容与清单不匹配"
            );
        }
    }
    Ok(())
}

fn pull(cache: &Path, layout: &Path, id: &str) -> Result<()> {
    let blobs = layout.join("blobs/sha256");
    fs::create_dir_all(&blobs)?;
    let path = blobs.join(id);
    incremental::fetch(cache, &blobs, id, None)?;
    // 清单从可信源取回并验证后，才允许按其指定的长度和摘要读取其他节点的配置和层。
    let manifest = read(&path)?;
    let layers = manifest["layers"].as_array().context("缺少 OCI 层")?;
    for child in layers.iter().chain([&manifest["config"]]) {
        incremental::fetch(cache, &blobs, descriptor(child)?, child["size"].as_u64())?;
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

// Worker 启动时先发布内置镜像，其他节点和历史快照可直接按摘要取回。
pub fn bootstrap() -> Result<()> {
    let cache = home().join(".cache");
    let raw = fs::read_to_string(cache.join("image"))?;
    let id = sha(raw.trim())?;
    bootstrap_image(&cache, id)?;
    let desktop = cache.join("desktop").join(id);
    if desktop.try_exists()? {
        bootstrap_image(&cache, sha(fs::read_to_string(desktop)?.trim())?)?;
    }
    Ok(())
}

fn bootstrap_image(cache: &Path, id: &str) -> Result<()> {
    // 已发布的只读基础镜像按需加载。缓存完整后即使对象存储离线也能重新启动。
    if crate::distribution::prepare("public", id)?.is_some() {
        return Ok(());
    }
    let layout = cache.join("oci").join(id);
    if layout.exists() {
        publish(&layout, id)?;
    }
    prepare(cache, id, None)?;
    if layout.is_dir() {
        publish_verified("public", id)?;
    }
    // 安装包解压好的基础镜像会跳过 prepare 的冷路径，也要让后续远端版本能找到它。
    if let Ok(key) = root_key(cache, id) {
        remember_root(cache, &key, id);
    }
    Ok(())
}

pub async fn prefetch(team: String, id: String) -> bool {
    remote()
        && tokio::task::spawn_blocking(move || -> Result<String> {
            if crate::distribution::runtime(&team, &id)?.is_some() {
                return Ok(id);
            }
            prepare(&home().join(".cache"), &id, None)
        })
        .await
        .is_ok_and(|r| r.is_ok())
}

// 同一节点的多个版本可以只改 OCI 配置。只有层描述（顺序、编码、摘要）和
// 解压后的 diff_ids 都一致时才复用只读文件；不把标签、挂载或工作盘当作共享依据。
fn root_key(cache: &Path, id: &str) -> Result<String> {
    let blobs = cache.join("oci").join(sha(id)?).join("blobs/sha256");
    let verified = |hash: &str| -> Result<Value> {
        let bytes = fs::read(blobs.join(hash))?;
        ensure!(
            crate::model::digest(&bytes) == hash,
            "本地镜像元数据摘要不一致"
        );
        Ok(serde_json::from_slice(&bytes)?)
    };
    let manifest = verified(id)?;
    let config = verified(descriptor(&manifest["config"])?)?;
    let layers = manifest["layers"].as_array().context("缺少镜像层")?;
    let root = &config["rootfs"];
    ensure!(
        manifest["schemaVersion"] == 2
            && root["type"] == "layers"
            && root["diff_ids"]
                .as_array()
                .is_some_and(|ids| ids.len() == layers.len()),
        "无效根文件系统"
    );
    Ok(crate::model::digest(serde_json::to_vec(&(layers, root))?))
}

fn remember_root(cache: &Path, key: &str, id: &str) {
    let keys = cache.join("oci-roots");
    // 可重建的提示，不因只读缓存或索引写入失败影响启动。
    let _ = fs::create_dir_all(&keys).and_then(|_| fs::write(keys.join(key), id));
}

fn link_root(cache: &Path, id: &str, dest: &Path) -> bool {
    let source = cache.join("images").join(id);
    if cache.join("lazy-pins").join(id).exists() || !lazy::ready(&source) {
        return false;
    }
    Command::new("cp")
        .arg("-al")
        .arg(source)
        .arg(dest)
        .status()
        .is_ok_and(|s| s.success())
}

fn prepare(cache: &Path, id: &str, build: Option<&str>) -> Result<String> {
    sha(id)?;
    let layouts = cache.join("oci");
    let roots = cache.join("images");
    if build.is_none() && lazy::ready(&roots.join(id)) {
        return Ok(id.into());
    }
    fs::create_dir_all(&layouts)?;
    // 新纳管的空盘节点只带镜像摘要，首次解包需要同时建立根文件系统缓存。
    fs::create_dir_all(&roots)?;
    // 同一主机的多个 Worker 可能并发回填；临时目录与目标同盘，发布时只做 rename。
    let lock = fs::File::open(&layouts)?;
    lock.lock()?;
    if build.is_none() {
        if lazy::ready(&roots.join(id)) {
            return Ok(id.into());
        }
        if remote() {
            match lazy::mount(cache, id) {
                Ok(true) => return Ok(id.into()),
                Ok(false) => {}
                Err(e) => tracing::warn!(image = id, error = %e, "按需挂载失败，回退 OCI"),
            }
        }
    }
    let base = layouts.join(id);
    let tmp = tempfile::tempdir_in(cache)?;
    let layout = tmp.path().join("layout");
    if !base.exists() {
        ensure!(remote(), "缺少本地 OCI 镜像");
        pull(cache, &layout, id)?;
        fs::rename(&layout, &base)?;
    }
    let target = if let Some(rev) = build {
        // 只变更版本标签，共享只读层。环境密文和挂载卷在实例启动时单独注入。
        fs::create_dir(&layout)?;
        for name in ["index.json", "oci-layout"] {
            fs::copy(base.join(name), layout.join(name))?;
        }
        ensure!(
            Command::new("cp")
                .arg("-al")
                .arg(base.join("blobs"))
                .arg(&layout)
                .status()?
                .success(),
            "无法复用镜像层"
        );
        umoci(
            &layout,
            "config",
            &[
                "--no-history",
                "--config.label",
                &format!("org.opencontainers.image.revision={rev}"),
            ],
        )?;
        ensure!(
            Command::new("umoci")
                .args(["gc", "--layout"])
                .arg(&layout)
                .status()?
                .success(),
            "无法清理未引用层"
        );
        let index = read(&layout.join("index.json"))?;
        let next = descriptor(&index["manifests"][0])?;
        if remote() {
            publish(&layout, next)?;
        }
        if !layouts.join(next).exists() {
            fs::rename(&layout, layouts.join(next))?;
        }
        next.to_owned()
    } else {
        id.to_owned()
    };
    if !lazy::ready(&roots.join(&target)) {
        let bundle = tmp.path().join("bundle");
        // 索引只作提示。锁内重新验证候选版本，索引失效、跨盘或硬链接数到限时正常解包。
        let keys = cache.join("oci-roots");
        let key = root_key(cache, &target).ok();
        let linked = key.as_ref().is_some_and(|key| {
            let peer = if build.is_some() && lazy::ready(&roots.join(id)) {
                Some(id.to_owned())
            } else {
                fs::read_to_string(keys.join(key)).ok()
            };
            peer.is_some_and(|peer| {
                peer != target
                    && root_key(cache, &peer).as_ref().ok() == Some(key)
                    && link_root(cache, &peer, &bundle)
            })
        });
        if linked {
            fs::rename(&bundle, roots.join(&target))?;
        } else {
            // 失败的 cp 可能留下部分文件；禁止二次合并到已有目录。
            let bundle = tmp.path().join("unpack");
            umoci(
                &layouts.join(&target),
                "unpack",
                &[bundle.to_str().context("镜像缓存路径无效")?],
            )?;
            fs::rename(bundle.join("rootfs"), roots.join(&target))?;
        }
        if let Some(key) = key {
            remember_root(cache, &key, &target);
        }
    }
    Ok(target)
}

pub(crate) fn unpack_verified(cache: &Path, domain: &str, id: &str) -> Result<()> {
    // 重新从已验摘要的 OCI 布局解包，不能签名可变的工作目录或合并了外链的缓存。
    let layout = cache.join("oci").join(sha(id)?);
    crate::oci::verify_image(&layout, id)?;
    // 分发清单之外保留标准 OCI。未启用新内核栈的节点可按原协议拉取。
    if remote() {
        publish(&layout, id)?;
    }
    let tmp = tempfile::tempdir_in(cache)?;
    let bundle = tmp.path().join("bundle");
    umoci(
        &layout,
        "unpack",
        &[bundle.to_str().context("无效的解包路径")?],
    )?;
    crate::distribution::publish(domain, id, &bundle.join("rootfs"))
}

pub(crate) fn publish_verified(domain: &str, id: &str) -> Result<()> {
    if crate::distribution::needs_build(domain, id)? {
        unpack_verified(&home().join(".cache"), domain, id)?;
    }
    Ok(())
}

pub fn resolve(c: &Config, team: &str) -> crate::model::Result<String> {
    (|| -> Result<String> {
        if (!c.trial || c.pinned_image) && crate::distribution::runtime(team, &c.image)?.is_some() {
            return Ok(c.image.clone());
        }
        let image = prepare(
            &home().join(".cache"),
            &c.image,
            c.trial.then_some(c.build.as_str()),
        )?;
        if c.trial {
            publish_verified(&crate::distribution::scope(team), &image)?;
        }
        Ok(image)
    })()
    .map_err(|e| {
        tracing::warn!(error=%e,"OCI 模板准备失败");
        Fault::worker("OCI 模板构建或分发失败")
    })
}

// 只有完整模板解包成功并按需发布后，调用方才会原子更新本地别名。
pub fn install(id: &str) -> Result<()> {
    let cache = home().join(".cache");
    prepare(&cache, id, None)?;
    if remote() {
        publish(&cache.join("oci").join(id), id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_manifest_paths() {
        assert!(sha("../other").is_err());
        assert!(descriptor(&json!({"digest":"sha256:../other"})).is_err());
        assert!(children(&json!({"layers":[]})).is_err());
    }

    #[test]
    #[ignore = "需要 Linux、umoci 和 root"]
    fn build_and_unpack() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path();
        let base = cache.join("base");
        fs::create_dir(cache.join("oci"))?;
        ensure!(
            Command::new("umoci")
                .args(["init", "--layout"])
                .arg(&base)
                .status()?
                .success()
        );
        umoci(&base, "new", &[])?;
        let index = read(&base.join("index.json"))?;
        let id = descriptor(&index["manifests"][0])?;
        fs::rename(base, cache.join("oci").join(id))?;
        let rev = prepare(cache, id, Some("rev-test"))?;
        assert_ne!(rev, id);
        let blobs = cache.join("oci").join(&rev).join("blobs/sha256");
        let manifest = read(&blobs.join(&rev))?;
        let config = read(&blobs.join(descriptor(&manifest["config"])?))?;
        assert_eq!(
            config["config"]["Labels"]["org.opencontainers.image.revision"],
            "rev-test"
        );
        assert!(cache.join("images").join(rev).is_dir());
        Ok(())
    }
}
