//! 离线打包固定目录。没有 RUN、软件安装、远程下载、脚本执行或宿主状态访问。
use super::layout::{CONFIG, LIMIT, MANIFEST, TAR, architecture, check_path};
use crate::model::digest;
use anyhow::{Context, Result, ensure};
use serde_json::{Value as V, json};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use walkdir::WalkDir;

pub(super) fn layer(root: &Path, role: &str) -> Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut files = 0;
    let mut remaining = LIMIT;
    // 固定顺序、时间和属主，只保留“可执行”语义。重复打包不受构建机时间与用户影响。
    for (i, entry) in WalkDir::new(root)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter()
        .enumerate()
    {
        ensure!(i < 2048, "每层最多 2048 项");
        let entry = entry?;
        // 离线打包从 app/deps 目录读取，Worker 分发从摘要目录读取。归档里只保留角色和相对路径。
        let part = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("路径必须是 UTF-8")?;
        let name = if part.is_empty() {
            role.to_owned()
        } else {
            format!("{role}/{part}")
        };
        check_path(&name, role)?;
        let mut h = tar::Header::new_ustar();
        h.set_path(&name)?;
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(0);
        if entry.file_type().is_dir() {
            h.set_entry_type(tar::EntryType::Directory);
            h.set_mode(0o555);
            h.set_size(0);
            h.set_cksum();
            tar.append(&h, std::io::empty())?;
        } else {
            ensure!(
                entry.file_type().is_file() && name != role,
                "仅允许应用目录和普通文件"
            );
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(entry.path())?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && meta.nlink() == 1 && meta.len() <= remaining,
                "拒绝链接、特殊文件或超出 32 MiB 的层"
            );
            remaining -= meta.len();
            h.set_entry_type(tar::EntryType::Regular);
            h.set_mode(if meta.mode() & 0o111 != 0 {
                0o555
            } else {
                0o444
            });
            h.set_size(meta.len());
            h.set_cksum();
            let mut data = file.take(meta.len());
            tar.append(&h, &mut data)?;
            ensure!(data.limit() == 0, "打包期间源文件发生变化");
            files += 1;
        }
    }
    let bytes = tar.into_inner()?;
    ensure!(
        files > 0 && bytes.len() as u64 <= LIMIT,
        "应用层为空或 tar 超过 32 MiB"
    );
    Ok(bytes)
}

pub fn pack(args: &[String]) -> Result<()> {
    let [source, output] = args else {
        anyhow::bail!("用法：opensandbox oci-pack 源目录 新布局目录")
    };
    let src = Path::new(source);
    let dest = Path::new(output);
    ensure!(
        src.symlink_metadata()?.is_dir() && !dest.try_exists()?,
        "请提供普通目录，输出必须为新目录"
    );
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        ensure!(
            entry.file_type()?.is_dir()
                && matches!(entry.file_name().to_str(), Some("deps" | "app")),
            "输入只允许 app 和可选的 deps 目录"
        );
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(
        !parent.canonicalize()?.starts_with(src.canonicalize()?),
        "输出目录应在源目录之外"
    );
    let staging = tempfile::tempdir_in(parent)?;
    let root = staging.path();
    let blobs = root.join("blobs/sha256");
    fs::create_dir_all(&blobs)?;
    let blob = |media: &str, data: &[u8]| -> Result<V> {
        let hash = digest(data);
        fs::write(blobs.join(&hash), data)?;
        Ok(json!({"mediaType":media,"digest":format!("sha256:{hash}"),"size":data.len()}))
    };
    let mut layers = vec![];
    if src.join("deps").is_dir() {
        layers.push(blob(TAR, &layer(&src.join("deps"), "deps")?)?)
    }
    layers.push(blob(TAR, &layer(&src.join("app"), "app")?)?);
    let ids: Vec<_> = layers.iter().map(|v| &v["digest"]).collect();
    let config = blob(
        CONFIG,
        &serde_json::to_vec(
            &json!({"architecture":architecture(),"os":"linux","config":{},"rootfs":{"type":"layers","diff_ids":ids}}),
        )?,
    )?;
    let manifest = blob(
        MANIFEST,
        &serde_json::to_vec(
            &json!({"schemaVersion":2,"mediaType":MANIFEST,"config":config,"layers":layers}),
        )?,
    )?;
    fs::write(
        root.join("oci-layout"),
        br#"{"imageLayoutVersion":"1.0.0"}"#,
    )?;
    fs::write(
        root.join("index.json"),
        serde_json::to_vec(&json!({"schemaVersion":2,"manifests":[manifest]}))?,
    )?;
    fs::rename(root, dest)?;
    println!("{}", manifest["digest"].as_str().unwrap());
    Ok(())
}
