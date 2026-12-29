//! 管理员导入完整 OCI 模板。由 skopeo 处理 Registry 鉴权、索引选取和 Docker 格式转换。
use super::{layout, sha};
use crate::{builds::image, store::home};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
};

fn source(raw: &str) -> Result<String> {
    if Path::new(raw).is_absolute() {
        ensure!(
            !raw.contains(':') && Path::new(raw).is_dir(),
            "请提供 OCI 布局绝对目录"
        );
        return Ok(format!("oci:{raw}"));
    }
    let raw = raw.strip_prefix("docker://").unwrap_or(raw);
    let (repo, pin) = raw
        .split_once('@')
        .context("Registry 镜像必须固定到 @sha256:摘要")?;
    sha(pin)?;
    ensure!(
        repo.split('/').all(|s| !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b)))
            && !repo.rsplit('/').next().unwrap().contains(':'),
        "请提供无标签的 Registry 仓库路径"
    );
    Ok(format!("docker://{raw}"))
}

fn verify(root: &Path, d: &Value) -> Result<PathBuf> {
    ensure!(
        d.get("urls").is_none() && d.get("data").is_none(),
        "拒绝外部或内嵌层"
    );
    let id = sha(d["digest"].as_str().context("缺少摘要")?)?;
    let path = root.join("blobs/sha256").join(id);
    let mut hash = Sha256::new();
    let size = io::copy(&mut File::open(&path)?, &mut hash)?;
    ensure!(
        Some(size) == d["size"].as_u64() && hex::encode(hash.finalize()) == id,
        "OCI 大小或摘要不匹配"
    );
    Ok(path)
}

pub(super) fn validate(root: &Path, arch: &str) -> Result<String> {
    let index: Value = serde_json::from_slice(&fs::read(root.join("index.json"))?)?;
    let [desc] = index["manifests"].as_array().context("无清单")?.as_slice() else {
        bail!("需要唯一平台清单")
    };
    ensure!(
        desc["mediaType"] == layout::MANIFEST
            && desc["annotations"]["org.opencontainers.image.ref.name"] == "runtime",
        "无效的 OCI 模板索引"
    );
    let manifest: Value = serde_json::from_slice(&fs::read(verify(root, desc)?)?)?;
    let cfg: Value = serde_json::from_slice(&fs::read(verify(root, &manifest["config"])?)?)?;
    ensure!(
        cfg["architecture"] == arch && cfg["os"] == "linux",
        "镜像平台不匹配"
    );
    let layers = manifest["layers"].as_array().context("无镜像层")?;
    ensure!(
        !layers.is_empty()
            && cfg["rootfs"]["diff_ids"]
                .as_array()
                .is_some_and(|v| v.len() == layers.len()),
        "镜像层与配置不匹配"
    );
    for layer in layers {
        verify(root, layer)?;
    }
    Ok(sha(desc["digest"].as_str().context("缺少清单摘要")?)?.into())
}

pub fn template_import(args: &[String]) -> Result<()> {
    ensure!(unsafe { libc::geteuid() } == 0, "仅本机管理员可导入模板");
    let rootfs = args.first().is_some_and(|v| v == "--rootfs");
    let args = &args[usize::from(rootfs)..];
    let (raw, name, arch) = match args {
        [raw, name] => (raw, name, layout::architecture()),
        [raw, name, platform] => (
            raw,
            name,
            platform.strip_prefix("linux/").context("仅支持 Linux")?,
        ),
        _ => bail!("template-import [--rootfs] SOURCE NAME [linux/amd64|linux/arm64]"),
    };
    ensure!(matches!(arch, "amd64" | "arm64"), "不支持的平台");
    ensure!(
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
        "模板别名只允许小写字母数字和短横线"
    );
    let src = source(raw)?;
    let cache = home().join(".cache/oci");
    fs::create_dir_all(&cache)?;
    let tmp = tempfile::tempdir_in(&cache)?;
    let path = tmp.path().join("layout");
    // 只复制选定平台，不运行镜像入口。格式转换后的清单摘要可能不同于上游索引摘要。
    ensure!(
        Command::new("skopeo")
            .args([
                "--override-os",
                "linux",
                "--override-arch",
                arch,
                "copy",
                "--quiet",
                "--format",
                "oci",
                &src,
                &format!("oci:{}:runtime", path.display())
            ])
            .status()
            .context("请安装 skopeo")?
            .success(),
        "镜像复制失败"
    );
    let upstream = validate(&path, arch)?;
    let path = if rootfs {
        ensure!(
            arch == layout::architecture(),
            "所选平台与本机 guest 不匹配"
        );
        super::rootfs::inject(tmp.path(), &path, &upstream)?;
        path
    } else {
        wrap(tmp.path(), &path, arch)?
    };
    let id = validate(&path, arch)?;
    let dest = cache.join(&id);
    if std::env::var("OPENSANDBOX_ATTEST").as_deref() == Ok("1") {
        let evidence = tmp.path().join("evidence");
        ensure!(
            Command::new("bash")
                .arg(home().join("deploy/template-attest.sh"))
                .arg(&path)
                .arg(&id)
                .arg(&evidence)
                .status()?
                .success(),
            "模板扫描或签名验证失败"
        );
        let attestations = home().join(".cache/attestations").join(&id);
        fs::create_dir_all(&attestations)?;
        fs::rename(evidence, attestations.join(crate::model::id("scan")))?;
    }
    let lock = File::open(&cache)?;
    lock.lock()?;
    if dest.exists() {
        ensure!(validate(&dest, arch)? == id, "已有镜像缓存不匹配");
    } else {
        fs::rename(&path, &dest)?;
    }
    drop(lock);
    image::install(&id)?;
    if crate::distribution::enabled() {
        // 自助导入必须使用服务端绑定的工作区，缺少绑定时不得发布为公共包。
        let private = std::env::var("OPENSANDBOX_PRIVATE_BUILD").as_deref() == Ok("1");
        let domain = if private {
            let scope =
                std::env::var("OPENSANDBOX_PRIVATE_SCOPE").context("私有模板缺少分发范围")?;
            crate::distribution::check_digest(&scope)?;
            scope
        } else {
            "public".to_owned()
        };
        image::publish_verified(&domain, &id)?;
    }
    // 在线构建只在所属工作区登记摘要，绝不能进入节点公共别名。
    if std::env::var("OPENSANDBOX_PRIVATE_BUILD").as_deref() != Ok("1") {
        let aliases = home().join(".cache/imports");
        fs::create_dir_all(&aliases)?;
        fs::write(tmp.path().join("alias"), format!("{id}\n"))?;
        fs::rename(tmp.path().join("alias"), aliases.join(name))?;
    }
    println!(
        "{}",
        json!({"source":src,"sourceManifest":format!("sha256:{upstream}"),"mount":if rootfs { "/" } else { "/opt/imported" },"name":name,"image":id,"digest":format!("sha256:{id}"),"platform":format!("linux/{arch}")})
    );
    Ok(())
}

// 将上游文件树置于独立目录，基础镜像提供可信的 guest、解释器和工作目录。
// 不继承上游的入口、用户、环境或钩子，也绝不在宿主运行其中的程序。
fn wrap(tmp: &Path, source: &Path, arch: &str) -> Result<PathBuf> {
    ensure!(
        arch == layout::architecture(),
        "所选平台与本机 guest 不匹配"
    );
    let base = fs::read_to_string(home().join(".cache/image")).context("请先构建内置基础镜像")?;
    let base = home()
        .join(".cache/oci")
        .join(sha(&format!("sha256:{}", base.trim()))?);
    let out = tmp.join("runtime");
    fs::create_dir(&out)?;
    for file in ["oci-layout", "index.json"] {
        fs::copy(base.join(file), out.join(file))?;
    }
    ensure!(
        Command::new("cp")
            .arg("-al")
            .arg(base.join("blobs"))
            .arg(&out)
            .status()?
            .success(),
        "复用基础层失败"
    );
    let bundle = tmp.join("bundle");
    ensure!(
        Command::new("umoci")
            .args([
                "unpack",
                "--rootless",
                "--image",
                &format!("{}:runtime", source.display())
            ])
            .arg(&bundle)
            .status()?
            .success(),
        "上游镜像解包失败"
    );
    let tree = tmp.join("tree");
    fs::create_dir_all(tree.join("opt"))?;
    fs::rename(bundle.join("rootfs"), tree.join("opt/imported"))?;
    // scratch 镜像没有根目录元数据，解包器会沿用宿主 umask。仅开放挂载入口，保留镜像内部权限。
    fs::set_permissions(
        tree.join("opt/imported"),
        <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )?;
    for entry in walkdir::WalkDir::new(&tree) {
        let ty = entry?.file_type();
        ensure!(
            ty.is_dir() || ty.is_file() || ty.is_symlink(),
            "拒绝特殊设备及管道"
        );
    }
    let tar = tmp.join("import.tar");
    ensure!(
        Command::new("tar")
            .args([
                "--sort=name",
                "--mtime=@946684800",
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "--mode=u-s,g-s",
                "-C"
            ])
            .arg(&tree)
            .arg("-cf")
            .arg(&tar)
            .arg("opt/imported")
            .status()?
            .success(),
        "导入层归档失败"
    );
    ensure!(
        Command::new("umoci")
            .args([
                "raw",
                "add-layer",
                "--history.created",
                "1970-01-01T00:00:00Z",
                "--image",
                &format!("{}:runtime", out.display())
            ])
            .arg(tar)
            .status()?
            .success(),
        "追加导入层失败"
    );
    Ok(out)
}

// 先检查用户镜像的全部层，再交给 umoci 解包。限制累计解压大小，避免小归档耗尽节点空间。
pub(crate) fn scan_import(root: &Path, limit: u64) -> Result<u64> {
    use io::Read;
    let digest = validate(root, layout::architecture())?;
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("blobs/sha256").join(digest))?)?;
    let mut remaining = limit;
    let safe = |path: &Path| {
        path.components().all(|p| {
            matches!(
                p,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
    };
    for layer in manifest["layers"].as_array().unwrap() {
        let file = File::open(verify(root, layer)?)?;
        let reader: Box<dyn Read> = match layer["mediaType"].as_str() {
            Some("application/vnd.oci.image.layer.v1.tar+gzip") => {
                Box::new(flate2::read::MultiGzDecoder::new(file))
            }
            Some("application/vnd.oci.image.layer.v1.tar") => Box::new(file),
            _ => bail!("不支持的镜像压缩格式"),
        };
        let mut stream = reader.take(remaining + 1);
        let mut archive = tar::Archive::new(&mut stream);
        for item in archive.entries()? {
            let item = item?;
            let kind = item.header().entry_type();
            ensure!(
                safe(&item.path()?)
                    && (kind.is_file()
                        || kind.is_dir()
                        || kind.is_symlink()
                        || kind.is_hard_link()),
                "非法路径或设备"
            );
            if kind.is_hard_link() {
                ensure!(
                    safe(&item.link_name()?.context("无硬链接目标")?),
                    "非法硬链接"
                )
            }
        }
        io::copy(&mut stream, &mut io::sink())?;
        remaining = stream
            .limit()
            .checked_sub(1)
            .context("镜像超过工作区解压上限")?;
    }
    Ok(limit - remaining)
}
