//! 只接受普通应用文件。这里不调用 tar 解包命令、Docker、镜像入口或构建脚本。
use super::{Artifact, Layer, sha};
use crate::{
    model::{MIB, digest},
    store::run_root,
};
use anyhow::{Context, Result, ensure};
use flate2::read::MultiGzDecoder;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

pub(super) const LIMIT: u64 = 32 * MIB;
pub(super) const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub(super) const CONFIG: &str = "application/vnd.oci.image.config.v1+json";
pub(super) const TAR: &str = "application/vnd.oci.image.layer.v1.tar";
const GZIP: &str = "application/vnd.oci.image.layer.v1.tar+gzip";

pub(super) fn check_path(name: &str, role: &str) -> Result<()> {
    let mut parts = name.split('/');
    ensure!(
        parts.next() == Some(role)
            && name.len() <= 256
            && name.matches('/').count() <= 16
            && parts.all(|s| !matches!(s, "" | "." | "..")
                && !s.starts_with(".wh.")
                && !s.contains('\\')
                && !s.chars().any(char::is_control)),
        "非法的 OCI 层路径"
    );
    Ok(())
}

pub(super) fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

fn directory(path: &Path) -> Result<()> {
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
        "布局目录必须由 root 管理且不可被他人写入"
    );
    Ok(())
}

fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == 0
            && meta.mode() & 0o022 == 0
            && meta.nlink() == 1
            && meta.len() <= max,
        "OCI 文件类型、权限或大小无效"
    );
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len(), "读取期间文件大小发生变化");
    Ok(bytes)
}

fn blob(root: &Path, d: &V, media: &str, max: u64) -> Result<Vec<u8>> {
    ensure!(
        d["mediaType"] == media && d.get("urls").is_none() && d.get("data").is_none(),
        "只接受本地 OCI 描述符"
    );
    let key = sha(d["digest"].as_str().context("缺少摘要")?)?;
    let size = d["size"]
        .as_u64()
        .filter(|v| *v <= max)
        .context("OCI 描述符大小无效")?;
    let bytes = read(&root.join(key), size)?;
    ensure!(
        bytes.len() as u64 == size && digest(&bytes) == key,
        "OCI 文件摘要或大小校验失败"
    );
    Ok(bytes)
}

fn hash(data: &[u8]) -> String {
    format!("sha256:{}", digest(data))
}
fn cache(diff: &str) -> Result<PathBuf> {
    Ok(run_root().join("oci").join(sha(diff)?))
}

// 对实际只读树再次计算摘要。长度、类型、模式和内容均纳入，挂载时可以发现本地损坏。
fn tree(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut size = 0;
    for entry in WalkDir::new(path)
        .follow_root_links(false)
        .sort_by_file_name()
    {
        let entry = entry?;
        let p = entry.path();
        let name = p.strip_prefix(path)?.as_os_str().as_encoded_bytes();
        let meta = p.symlink_metadata()?;
        ensure!(
            meta.uid() == 0
                && meta.mode() & 0o7222 == 0
                && (meta.is_dir() || meta.is_file() && meta.nlink() == 1),
            "应用层出现链接或权限变化"
        );
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name);
        hasher.update(meta.mode().to_le_bytes());
        if meta.is_file() {
            size += meta.len();
            ensure!(size <= LIMIT, "应用层过大");
            hasher.update(meta.len().to_le_bytes());
            io::copy(&mut File::open(p)?, &mut hasher)?;
        }
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

// 仅将规范相对路径的普通文件逐一写入全新目录。归档中的用户、设备、链接和权限都没有宿主权限语义。
fn unpack(data: &[u8], role: &str, root: &Path) -> Result<()> {
    ensure!(
        data.len().is_multiple_of(512) && data.ends_with(&[0; 1024]),
        "tar 文件不完整"
    );
    let mut seen = HashSet::new();
    let mut files = 0;
    let mut archive = tar::Archive::new(data);
    for item in archive.entries()?.raw(true) {
        let mut item = item?;
        let kind = item.header().entry_type();
        ensure!(
            (kind.is_dir() && item.size() == 0) || kind.is_file(),
            "仅允许普通文件和目录"
        );
        let path = item.path()?;
        let name = path
            .to_str()
            .context("路径必须是 UTF-8")?
            .trim_end_matches('/');
        check_path(name, role)?;
        ensure!(
            seen.len() < 2048 && seen.insert(name.to_owned()),
            "文件重复或超过 2048 项"
        );
        let target = root.join(name);
        if kind.is_dir() {
            fs::create_dir_all(target)?;
        } else {
            ensure!(
                name != role && !item.path_bytes().ends_with(b"/"),
                "应用层根必须为目录"
            );
            fs::create_dir_all(target.parent().unwrap())?;
            let mode = if item.header().mode()? & 0o111 != 0 {
                0o555
            } else {
                0o444
            };
            let mut file = File::create_new(target)?;
            let copied = io::copy(&mut item, &mut file)?;
            ensure!(copied == item.size(), "tar 内容截断");
            file.set_permissions(Permissions::from_mode(mode))?;
            files += 1;
        }
    }
    ensure!(
        files > 0 && archive.into_inner().iter().all(|&b| b == 0),
        "应用层为空或包含尾随内容"
    );
    for dir in WalkDir::new(root.join(role)).contents_first(true) {
        let dir = dir?;
        if dir.file_type().is_dir() {
            fs::set_permissions(dir.path(), Permissions::from_mode(0o555))?
        }
    }
    Ok(())
}

pub(super) fn import(path: &Path, wanted: &str) -> Result<(Artifact, Vec<String>)> {
    ensure!(
        path.is_absolute() && path.canonicalize()? == path,
        "请使用本地绝对目录，不能经过软链接"
    );
    let blobs = path.join("blobs/sha256");
    for dir in [path, &path.join("blobs"), &blobs] {
        directory(dir)?
    }
    let layout: V = serde_json::from_slice(&read(&path.join("oci-layout"), MIB)?)?;
    ensure!(
        layout["imageLayoutVersion"] == "1.0.0",
        "需要 OCI Image Layout 1.0.0"
    );
    let index: V = serde_json::from_slice(&read(&path.join("index.json"), MIB)?)?;
    ensure!(index["schemaVersion"] == 2, "OCI 索引版本无效");
    let descriptor = index["manifests"]
        .as_array()
        .context("缺少 OCI 索引")?
        .iter()
        .find(|d| d["digest"] == wanted)
        .context("索引中没有指定摘要")?;
    let manifest: V = serde_json::from_slice(&blob(&blobs, descriptor, MANIFEST, MIB)?)?;
    ensure!(
        manifest["schemaVersion"] == 2 && manifest.get("mediaType").is_none_or(|t| t == MANIFEST),
        "需要 OCI image manifest"
    );
    let config: V = serde_json::from_slice(&blob(&blobs, &manifest["config"], CONFIG, MIB)?)?;
    let arch = architecture();
    ensure!(
        config["os"] == "linux"
            && config["architecture"] == arch
            && config["rootfs"]["type"] == "layers",
        "OCI 操作系统、架构或根文件系统不匹配"
    );
    ensure!(
        config["config"].is_null() || config["config"].as_object().is_some_and(|c| c.is_empty()),
        "应用层不得配置镜像启动参数或环境"
    );
    let layers = manifest["layers"].as_array().context("缺少应用层")?;
    let ids = config["rootfs"]["diff_ids"]
        .as_array()
        .context("缺少 diff_ids")?;
    ensure!(
        (1..=2).contains(&layers.len()) && ids.len() == layers.len(),
        "只接受 app 或 deps + app 两层布局"
    );
    let base = run_root().join("oci");
    fs::create_dir_all(&base)?;
    let stage = tempfile::tempdir_in(&base)?;
    let mut output = vec![];
    for (i, d) in layers.iter().enumerate() {
        let role = if i + 1 == layers.len() { "app" } else { "deps" };
        let bytes = if d["mediaType"] == GZIP {
            let gz = blob(&blobs, d, GZIP, LIMIT)?;
            let mut buf = vec![];
            MultiGzDecoder::new(&gz[..])
                .take(LIMIT + 1)
                .read_to_end(&mut buf)?;
            buf
        } else {
            blob(&blobs, d, TAR, LIMIT)?
        };
        ensure!(bytes.len() as u64 <= LIMIT, "解压后每层不能超过 32 MiB");
        let diff_id = hash(&bytes);
        ensure!(ids[i] == diff_id, "解压后摘要与配置 diff_ids 不符");
        unpack(&bytes, role, stage.path())?;
        output.push(Layer {
            role: role.into(),
            digest: d["digest"].as_str().unwrap().into(),
            diff_id,
            tree_digest: tree(&stage.path().join(role))?,
            size: bytes.len() as u64,
        });
    }
    // 全部校验成功才发布。按未压缩摘要复用依赖，相同内容不原地覆盖，运行中的挂载始终不变。
    let mut reused = vec![];
    for layer in &output {
        let dst = cache(&layer.diff_id)?;
        if dst.exists() || fs::rename(stage.path().join(&layer.role), &dst).is_err() {
            ensure!(tree(&dst)? == layer.tree_digest, "只读缓存已损坏，拒绝复用");
            reused.push(layer.role.clone());
        }
    }
    Ok((
        Artifact {
            digest: wanted.into(),
            layers: output,
        },
        reused,
    ))
}

pub(super) fn mounts(a: &Artifact) -> Result<Vec<V>> {
    mounts_at(a, &a.local_root()?)
}

pub(super) fn mounts_at(a: &Artifact, root: &Path) -> Result<Vec<V>> {
    directory(root)?;
    a.layers
        .iter()
        .map(|layer| {
            ensure!(
                matches!(layer.role.as_str(), "app" | "deps"),
                "应用层角色无效"
            );
            let src = root.join(sha(&layer.diff_id)?);
            ensure!(tree(&src)? == layer.tree_digest, "只读层校验失败");
            Ok(
                json!({"type":"bind","source":src,"destination":format!("/{}",layer.role),
            "options":["rbind","ro","nodev","nosuid"]}),
            )
        })
        .collect()
}

impl Artifact {
    // 导入后只保留了校验过的文件树。重新打包会改变 tar 头，不能把传输包摘要当作原始 diffID。
    pub(crate) fn send_layers(&self, out: impl Write) -> Result<()> {
        self.send_from(&self.local_root()?, out)
    }

    pub(super) fn send_from(&self, root: &Path, mut out: impl Write) -> Result<()> {
        for layer in &self.layers {
            let bytes = super::pack::layer(&root.join(sha(&layer.diff_id)?), &layer.role)?;
            out.write_all(&(bytes.len() as u32).to_be_bytes())?;
            out.write_all(&bytes)?;
        }
        Ok(())
    }

    pub(crate) fn receive_layers(&self, mut input: impl Read, run: &Path) -> Result<()> {
        sha(&self.digest)?;
        let roles: &[&str] = match self.layers.len() {
            1 => &["app"],
            2 => &["deps", "app"],
            _ => anyhow::bail!("应用层数量无效"),
        };
        // 每个 Pod 只服务一次会话。两层全部验完才发布，禁止在已运行的实例上替换制品。
        let target = run.join("oci");
        ensure!(!target.try_exists()?, "本 Pod 已有应用层");
        let stage = tempfile::tempdir_in(run)?;
        for (layer, role) in self.layers.iter().zip(roles) {
            ensure!(layer.role == *role && layer.size <= LIMIT, "应用层描述无效");
            sha(&layer.digest)?;
            let name = sha(&layer.diff_id)?;
            let mut length = [0; 4];
            input.read_exact(&mut length)?;
            let n = u32::from_be_bytes(length) as u64;
            ensure!(n <= LIMIT, "应用层传输超出上限");
            let mut data = vec![0; n as usize];
            input.read_exact(&mut data)?;
            unpack(&data, role, stage.path())?;
            let path = stage.path().join(role);
            ensure!(tree(&path)? == layer.tree_digest, "传输后应用层内容不一致");
            fs::rename(path, stage.path().join(name))?;
        }
        fs::rename(stage.path(), target)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/integration/ack_artifact.rs"]
mod ack_artifact_tests;
