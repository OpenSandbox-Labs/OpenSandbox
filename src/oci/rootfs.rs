//! 保留原始 OCI 层和配置，只在最上层加入 guest 和启动说明。
use super::sha;
use crate::store::home;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

// 不能用 exists() 检查上游文件，悬空链接同样占用路径，其他错误应中止导入。
fn absent(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn inject(tmp: &Path, layout: &Path, id: &str) -> Result<()> {
    let blobs = layout.join("blobs/sha256");
    let manifest: Value = serde_json::from_slice(&fs::read(blobs.join(id))?)?;
    let config = sha(manifest["config"]["digest"].as_str().context("缺少配置")?)?;
    let cfg: Value = serde_json::from_slice(&fs::read(blobs.join(config))?)?;
    let image = format!("{}:runtime", layout.display());
    let bundle = tmp.join("check");
    ensure!(
        Command::new("umoci")
            .args(["unpack", "--rootless", "--image", &image])
            .arg(&bundle)
            .status()?
            .success(),
        "无法检查镜像布局"
    );
    let root = bundle.join("rootfs");
    ensure!(absent(&root.join(".opensandbox"))?, "镜像占用保留目录");
    // Debian usrmerge 的 /bin 是相对链接。只接受已知布局，不沿镜像链接访问宿主。
    let bin = match fs::read_link(root.join("bin")) {
        Ok(p) => {
            ensure!(
                p == Path::new("usr/bin") || p == Path::new("/usr/bin"),
                "不支持的 /bin 链接"
            );
            ensure!(root.join("usr").symlink_metadata()?.is_dir(), "无效 usr");
            "usr/bin"
        }
        Err(_) => "bin",
    };
    ensure!(
        root.join(bin).symlink_metadata()?.is_dir(),
        "镜像必须包含 bin 目录"
    );
    let fallback = absent(&root.join(bin).join("bash"))?;
    // 签名前还要从最终清单解包，先释放上游检查用的完整文件树。
    fs::remove_dir_all(bundle)?;
    // Guest 与解释器将以可信代码身份执行，只从内置镜像的签名只读视图注入。
    let base = fs::read_to_string(home().join(".cache/image"))?;
    let base = crate::builds::image::bootstrap_image(base.trim())?;
    let tree = tmp.join("guest");
    ensure!(
        Command::new("bash")
            .arg(home().join("deploy/template-runtime.sh"))
            .arg(&base)
            .arg(&tree)
            .arg(bin)
            .arg(if fallback { "1" } else { "0" })
            .status()?
            .success(),
        "无法打包 guest，请检查 patchelf 和基础镜像"
    );
    let launch = tree.join(".opensandbox/launch.json");
    fs::write(&launch, serde_json::to_vec(&cfg["config"])?)?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(launch, fs::Permissions::from_mode(0o644))?;
    let tar = tmp.join("runtime.tar");
    let mut files = vec![format!("{bin}/opensandbox-guest")];
    // 通道版本随注入的 Guest 分发；升级前的基础镜像继续用单次 exec。
    let marker = ".opensandbox-channel-v1";
    if base.join(marker).is_file() {
        fs::write(tree.join(marker), [])?;
        files.push(marker.to_owned());
    }
    if tree.join(bin).join("opensandbox-interpreter").is_file() {
        files.push(format!("{bin}/opensandbox-interpreter"));
    }
    if fallback {
        files.push(format!("{bin}/bash"));
    }
    ensure!(
        Command::new("tar")
            .args(["--sort=name", "--mtime=@0", "--owner=0", "--group=0", "-C"])
            .arg(tree)
            .arg("-cf")
            .arg(&tar)
            // scratch 通常不带根目录条目。显式写入 0755 的根，避免解包继承宿主 0077 umask。
            .args(["--no-recursion", ".", "--recursion", ".opensandbox",])
            .args(files)
            .status()?
            .success(),
        "guest 打包失败"
    );
    ensure!(
        Command::new("umoci")
            .args([
                "raw",
                "add-layer",
                "--history.created",
                "1970-01-01T00:00:00Z",
                "--image",
                &image
            ])
            .arg(tar)
            .status()?
            .success(),
        "guest 层写入失败"
    );
    Ok(())
}
