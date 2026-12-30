//! JuiceFS CE 1.4.2 的 quota 子命令操作元数据，实际生效值必须从 Worker 的 FUSE 目录回读。
use crate::{
    model::{Fault, MIB, Result, safe_id},
    store,
};
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn mounted(path: &Path, table: &str) -> bool {
    let Some(path) = path.to_str() else {
        return false;
    };
    let key = path
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    table
        .lines()
        .any(|s| s.split_whitespace().nth(4) == Some(&key) && s.contains(" - fuse.juicefs "))
}

pub fn root() -> Result<PathBuf> {
    let path = env::var_os("OPENSANDBOX_JUICEFS_ROOT")
        .map(PathBuf::from)
        .ok_or_else(|| Fault::worker("未配置 JuiceFS 挂载根"))?;
    if !path.is_absolute()
        || path.parent().is_none()
        || !mounted(&path, &fs::read_to_string("/proc/self/mountinfo")?)
        || path.canonicalize()? != path
        || !path.symlink_metadata()?.is_dir()
    {
        return Err(Fault::worker("JuiceFS 未挂载，拒绝使用本地空目录"));
    }
    Ok(path)
}

fn cli(args: &[&str], options: &[&str]) -> Result<Vec<u8>> {
    let password = store::state_root().join("juicefs-pg");
    let meta = password.symlink_metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o077 != 0 || meta.len() == 0 {
        return Err(Fault::worker("JuiceFS 元数据库凭据文件权限不安全"));
    }
    let port = store::env_or("OPENSANDBOX_PG_PORT", "15432")
        .parse::<u16>()
        .ok()
        .filter(|n| *n != 0)
        .ok_or_else(|| Fault::worker("JuiceFS 元数据库端口错误"))?;
    // 与部署脚本共用无密码地址。禁止继承明文环境凭据或把客户端错误输出透传到日志、API。
    let out = Command::new("/usr/bin/timeout")
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("META_PASSWORD_FILE", password)
        .args(["-k", "2s", "12s", "/usr/local/bin/juicefs", "--no-agent"])
        .args(args)
        .arg(format!(
            "postgres://juicefs@127.0.0.1:{port}/juicefs?sslmode=disable"
        ))
        .args(options)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(Fault::worker("JuiceFS 元数据操作失败"));
    }
    Ok(out.stdout)
}

fn validate(mount: &Path) -> Result<()> {
    // 防止外部挂载点与配额命令实际管理的文件系统不一致。
    let config: Value = serde_json::from_slice(&fs::read(mount.join(".config"))?)?;
    let status: Value = serde_json::from_slice(&cli(&["status"], &[])?)?;
    let uuid = config["Format"]["UUID"].as_str().filter(|s| !s.is_empty());
    if uuid.is_none() || uuid != status["Setting"]["UUID"].as_str() {
        return Err(Fault::worker("JuiceFS 挂载与配额元数据库不匹配"));
    }
    Ok(())
}
pub fn check() -> Result<()> {
    validate(&root()?)?;
    // 根目录无需设置配额，但读取操作必须能走通当前元数据后端。
    cli(&["quota", "get"], &["--path", "/"])?;
    Ok(())
}

fn volume_path(base: &Path, p: &Path, scope: &str) -> Result<String> {
    let id = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    if !safe_id(scope) || !safe_id(id) || p != base.join(scope).join("volumes").join(id) {
        return Err(Fault::bad("非法 JuiceFS 卷路径"));
    }
    Ok(format!("/{scope}/volumes/{id}"))
}

struct Volume<'a> {
    path: &'a Path,
    key: String,
    marker: PathBuf,
}
impl<'a> Volume<'a> {
    fn open(path: &'a Path, write: bool) -> Result<Self> {
        let base = root()?;
        let scope = store::scope();
        let key = volume_path(&base, path, &scope)?;
        if write {
            validate(&base)?;
        }
        let ns = base.join(scope);
        let admin = ns.join(".volume-quota");
        let dev = base.metadata()?.dev();
        for node in [&ns, path.parent().unwrap(), &admin, path] {
            if write && node != path && !node.try_exists()? {
                fs::create_dir(node).or_else(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        Ok(())
                    } else {
                        Err(e)
                    }
                })?;
            }
            if node.try_exists()? || node.is_symlink() {
                let info = node.symlink_metadata()?;
                if !info.is_dir() || info.dev() != dev {
                    return Err(Fault::worker("JuiceFS 卷路径含链接或非预期挂载"));
                }
            }
        }
        Ok(Self {
            path,
            key,
            marker: admin.join(path.file_name().unwrap()),
        })
    }
    fn saved(&self) -> Result<Option<(u64, u64)>> {
        if self.marker.is_symlink() {
            return Err(Fault::worker("JuiceFS 卷记录不能为符号链接"));
        }
        if !self.marker.try_exists()? {
            return Ok(None);
        }
        let (ino, bytes): (u64, u64) = serde_json::from_slice(&fs::read(&self.marker)?)?;
        if self.path.symlink_metadata()?.ino() != ino {
            return Err(Fault::conflict("JuiceFS 卷目录已被替换"));
        }
        Ok(Some((ino, bytes)))
    }
    fn read(&self) -> Result<(u64, u64)> {
        let (ino, bytes) = self
            .saved()?
            .ok_or_else(|| Fault::conflict("JuiceFS 卷未登记"))?;
        if bytes == 0 {
            return Err(Fault::worker("JuiceFS 目录配额尚未生效"));
        }
        // 发布节点的配额记录会先于其他客户端的心跳到达。命中时直接返回，落后时只等本节点刷新。
        self.wait_quota(ino, bytes, Duration::from_secs(5))
    }

    fn wait_quota(&self, ino: u64, bytes: u64, timeout: Duration) -> Result<(u64, u64)> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.path.symlink_metadata()?.ino() != ino {
                return Err(Fault::conflict("JuiceFS 卷目录已变更"));
            }
            let space = super::space(self.path)?;
            if space.0 == bytes {
                return Ok(space);
            }
            if Instant::now() >= deadline {
                return Err(Fault::worker("等待 JuiceFS 客户端刷新配额超时"));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    fn set(&self, mb: i64, create: bool) -> Result<()> {
        let bytes = mb
            .checked_mul(MIB as i64)
            .filter(|n| *n > 0)
            .ok_or_else(|| Fault::bad("卷容量无效"))? as u64;
        if !self.path.try_exists()? {
            if !create || self.marker.try_exists()? {
                return Err(Fault::conflict("JuiceFS 卷目录缺失"));
            }
            fs::create_dir(self.path)?;
        }
        let ino = self.path.symlink_metadata()?.ino();
        let saved = self.saved()?;
        if saved.is_none() {
            if !create || fs::read_dir(self.path)?.next().is_some() {
                return Err(Fault::conflict("拒绝接管无归属的 JuiceFS 卷"));
            }
            super::atomic(&self.marker, &serde_json::json!([ino, 0]))?;
        }
        if saved.is_none_or(|(_, n)| n == 0) {
            fs::set_permissions(self.path, fs::Permissions::from_mode(0o700))?;
            std::os::unix::fs::chown(self.path, Some(1000), Some(1000))?;
        } else {
            let (size, free) = super::space(self.path)?;
            if size == bytes && saved == Some((ino, bytes)) {
                return Ok(());
            }
            // 多客户端上报用量存在延迟。只在缩容时核对实际目录，避免把刚写完的数据漏掉。
            let mut used = size.saturating_sub(free);
            if bytes < size {
                let out = Command::new("/usr/bin/timeout")
                    .args(["-k", "2s", "12s", "/usr/bin/du", "-sx", "-B1", "--"])
                    .arg(self.path)
                    .output()?;
                let measured = std::str::from_utf8(&out.stdout)
                    .ok()
                    .and_then(|s| s.split_whitespace().next())
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|_| out.status.success())
                    .ok_or_else(|| Fault::worker("无法确认 JuiceFS 卷实际用量"))?;
                used = used.max(measured);
            }
            if used > bytes {
                return Err(Fault::conflict("JuiceFS 卷已用容量超过目标容量"));
            }
        }
        // 不带单位时 CE 按 GiB 解释，M 后缀明确指定 2^20 字节。CLI 输出会舍入，不能用于回读。
        cli(
            &["quota", "set"],
            &[
                "--path",
                &self.key,
                "--capacity",
                &format!("{mb}M"),
                "--inodes",
                "16384",
            ],
        )?;
        self.wait_quota(ino, bytes, Duration::from_secs(25))?;
        super::atomic(&self.marker, &serde_json::json!([ino, bytes]))
    }
}
pub fn create(p: &Path, mb: i64) -> Result<()> {
    Volume::open(p, true)?.set(mb, true)
}
pub fn resize(p: &Path, mb: i64) -> Result<()> {
    Volume::open(p, true)?.set(mb, false)
}
pub fn space(p: &Path) -> Result<(u64, u64)> {
    Volume::open(p, false)?.read()
}
pub fn remove(p: &Path) -> Result<()> {
    let v = Volume::open(p, true)?;
    if p.try_exists()? {
        v.saved()?
            .ok_or_else(|| Fault::conflict("拒绝删除无归属的 JuiceFS 卷"))?;
        cli(&["quota", "delete"], &["--path", &v.key])?;
        fs::remove_dir_all(p)?;
    }
    if v.marker.try_exists()? {
        fs::remove_file(v.marker)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_fuse_mount_and_scope() {
        let base = Path::new("/state/juice fs");
        let info = r"1 2 0:2 / /state/juice\040fs rw - fuse.juicefs JuiceFS:opensandbox rw";
        assert!(mounted(base, info));
        assert!(!mounted(base, &info.replace("fuse.juicefs", "ext4")));
        assert!(!mounted(Path::new("/state"), info));
        assert_eq!(
            volume_path(base, &base.join("test/volumes/id-1"), "test").unwrap(),
            "/test/volumes/id-1"
        );
        for name in [
            "other/volumes/id",
            "test/volumes/../id",
            "test/volumes/id/sub",
            "test/volumes/--opt=bad",
        ] {
            assert!(volume_path(base, &base.join(name), "test").is_err());
        }
    }
    #[test]
    #[ignore = "需要 Linux 上的真实 JuiceFS CE、独立测试命名空间和私有元数据凭据文件"]
    fn real_juice_quota() {
        check().unwrap();
        let base = root().unwrap().join(store::scope()).join("volumes");
        let p = base.join(format!("quota-test-{}", std::process::id()));
        assert!(!p.exists());
        create(&p, 17).unwrap();
        assert_eq!(space(&p).unwrap().0, 17 * MIB);
        fs::write(p.join("kept"), vec![1u8; 2 * MIB as usize]).unwrap();
        fs::File::open(p.join("kept")).unwrap().sync_all().unwrap();
        create(&p, 17).unwrap();
        assert!(resize(&p, 1).is_err());
        // 模拟管理节点先发布新容量，当前节点下一次心跳才看到更新。实际配额由真实 CLI 修改。
        let volume = Volume::open(&p, false).unwrap();
        let ino = p.symlink_metadata().unwrap().ino();
        super::super::atomic(&volume.marker, &serde_json::json!([ino, 33 * MIB])).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(250));
                resize(&p, 33).unwrap();
            });
            assert_eq!(space(&p).unwrap().0, 33 * MIB);
        });
        assert!(volume.wait_quota(ino, 17 * MIB, Duration::ZERO).is_err());
        assert!(
            volume
                .wait_quota(ino + 1, 33 * MIB, Duration::ZERO)
                .is_err()
        );
        assert_eq!(fs::read(p.join("kept")).unwrap().len(), 2 * MIB as usize);
        remove(&p).unwrap();
        remove(&p).unwrap();
        assert!(!p.exists());
    }
}
