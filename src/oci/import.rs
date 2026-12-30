//! 管理员导入完整 OCI 模板。由 skopeo 处理 Registry 鉴权、索引选取和 Docker 格式转换。
use super::{layout, sha};
use crate::{builds::image, store::home};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::PermissionsExt,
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
    ensure!(
        crate::distribution::publisher(),
        "请在配置了签名私钥的发布机上导入模板"
    );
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
    // 自助导入只接受任务绑定的工作区，缺少授权时不能退回公共发布。
    let private = std::env::var("OPENSANDBOX_PRIVATE_BUILD").as_deref() == Ok("1");
    let domain = if private {
        let scope = std::env::var("OPENSANDBOX_PRIVATE_SCOPE").context("私有模板缺少分发范围")?;
        crate::distribution::check_digest(&scope)?;
        scope
    } else {
        "public".to_owned()
    };
    let src = source(raw)?;
    let cache = home().join(".cache");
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
        let attestations = cache.join("attestations").join(&id);
        fs::create_dir_all(&attestations)?;
        fs::rename(evidence, attestations.join(crate::model::id("scan")))?;
    }
    // OCI 仅在临时目录中作为构建输入，签名文件包发布成功后才原子切换公共别名。
    image::publish_layout(&path, &domain, &id)?;
    if !private {
        let aliases = cache.join("imports");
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
    let id = fs::read_to_string(home().join(".cache/image")).context("请先构建内置基础镜像")?;
    let id = id.trim();
    crate::distribution::check_digest(id)?;
    let base = home().join(".cache/oci").join(id);
    let out = tmp.join("runtime");
    // 仅在临时副本上追加用户文件，防止内置构建输入被修改或替换。
    fs::create_dir(&out)?;
    ensure!(
        Command::new("cp")
            .arg("-R")
            .args(["index.json", "oci-layout", "blobs"].map(|name| base.join(name)))
            .arg(&out)
            .status()?
            .success(),
        "复制基础镜像失败"
    );
    super::verify_image(&out, id)?;
    // 追加层完成即释放解包树和未压缩的 tar，避免签名打包时同时占用磁盘。
    let stage = tempfile::tempdir_in(tmp)?;
    let tmp = stage.path();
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
    // 最小基础镜像可能没有 /opt。显式归档两级入口，避免解包时继承发布机的 077 掩码。
    // 不递归改权限，用户镜像内部的私有文件仍按原权限访问。
    for path in ["opt", "opt/imported"] {
        fs::set_permissions(tree.join(path), fs::Permissions::from_mode(0o755))?;
    }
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
            .arg("opt")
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
