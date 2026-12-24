//! 可选的共享盘冷启动路径。只信任运维独立下发的本地摘要，远端块由内核逐次校验。
use super::{Result, ensure, fs, sha};
use std::{env, path::Path, process::Command};

pub(super) fn ready(root: &Path) -> bool {
    // 节点重启后挂载消失，空挂载点不能当作已解包的镜像。
    fs::read_dir(root).is_ok_and(|mut entries| matches!(entries.next(), Some(Ok(_))))
}

pub(super) fn mount(cache: &Path, id: &str) -> Result<bool> {
    let Some(shared) = env::var_os("OPENSANDBOX_LAZY_DIR") else {
        return Ok(false);
    };
    let pin = cache.join("lazy-pins").join(sha(id)?);
    if !pin.try_exists()? {
        return Ok(false);
    }
    let raw = fs::read_to_string(pin)?;
    let hash = sha(raw.trim())?;
    let dir = Path::new(&shared).join(hash);
    ensure!(dir.is_absolute(), "共享镜像目录必须是绝对路径");
    let root = cache.join("images").join(id);
    fs::create_dir_all(&root)?;
    let name = format!("opensandbox-{}-{}", std::process::id(), &id[..16]);
    // 固定格式，避免读取共享盘上的不可信超级块。页缓存淘汰后仍重新校验。
    ensure!(
        Command::new("veritysetup")
            .args(["open", "--no-superblock", "--salt=-"])
            .arg(dir.join("root.sqfs"))
            .arg(&name)
            .arg(dir.join("root.verity"))
            .arg(hash)
            .status()?
            .success(),
        "无法打开校验设备"
    );
    let mounted = Command::new("mount")
        .args(["-t", "squashfs", "-o", "ro,nodev,nosuid"])
        .arg(format!("/dev/mapper/{name}"))
        .arg(&root)
        .status();
    // mount 持有设备引用，延迟删除使卸载后自动回收映射和 loop 设备。
    if !Command::new("veritysetup")
        .args(["close", "--deferred", &name])
        .status()
        .is_ok_and(|s| s.success())
    {
        tracing::warn!(device = name, "需手动回收校验设备");
    }
    ensure!(mounted?.success(), "挂载只读镜像失败");
    tracing::info!(image = id, "已挂载按需读取的 SquashFS 镜像");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "通过 tests/lazy-image.sh 准备校验设备"]
    fn mount_fixture() -> Result<()> {
        let cache = env::var("LAZY_TEST_CACHE")?;
        let cache = Path::new(&cache);
        let id = env::var("LAZY_TEST_IMAGE")?;
        assert!(mount(cache, &id)?);
        assert!(ready(&cache.join("images").join(id)));
        Ok(())
    }
}
