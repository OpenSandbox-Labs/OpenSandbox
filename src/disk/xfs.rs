//! 工作盘和卷使用专用 XFS，项目归属记录保存在 guest 可见目录以外。
use crate::model::{Fault, MIB, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};

const INHERIT: u32 = 0x200;
const INODES: u64 = 16384;
const ADMIN: &str = ".osb-projects";

pub fn root() -> PathBuf {
    std::env::var_os("OPENSANDBOX_XFS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::store::state_root().join("xfs"))
}

// Linux UAPI linux/fs.h 的 fsxattr，修改项目属性时原样保留其它文件系统标志。
#[derive(Default)]
#[repr(C)]
struct Attr {
    flags: u32,
    extsize: u32,
    nextents: u32,
    project: u32,
    cowextsize: u32,
    pad: [u8; 8],
}
fn attr(dir: &File, set: Option<Attr>) -> Result<Attr> {
    let op = if set.is_some() {
        0x401c5820_u32
    } else {
        0x801c581f_u32
    };
    let mut value = set.unwrap_or_default();
    // FS_IOC_FSGETXATTR / FS_IOC_FSSETXATTR 的参数必须是完整、可写的 28 字节结构。
    if unsafe { libc::ioctl(dir.as_raw_fd(), op as _, &mut value) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(value)
}

// Linux UAPI linux/dqblk_xfs.h 的 fs_disk_quota。块为 512 字节，尾部计时和实时设备字段不参与调整。
#[derive(Default)]
#[repr(C)]
struct Quota {
    version: i8,
    flags: i8,
    mask: u16,
    id: u32,
    blocks: u64,
    soft_blocks: u64,
    inodes: u64,
    soft_inodes: u64,
    used: u64,
    files: u64,
    tail: [u64; 7],
}
fn quota(dir: &File, id: u32, limit: Option<u64>) -> Result<Option<Quota>> {
    let mut q = Quota {
        id,
        version: 1,
        flags: 2,
        ..Quota::default()
    };
    let op = if let Some(blocks) = limit {
        // 同时更新硬限制并清除软限制，释放项目时两者都置零。
        q.mask = 15;
        q.blocks = blocks;
        q.inodes = if blocks == 0 { 0 } else { INODES };
        4 // Q_XSETQLIM
    } else {
        3
    }; // Q_XGETQUOTA
    let cmd = ((0x5800_u32 + op) << 8) | 2; // QCMD(..., PRJQUOTA)
    // quotactl_fd 直接以已固定的目录定位超级块，不拼接设备名或调用 shell。
    #[cfg(target_os = "linux")]
    let result =
        if unsafe { libc::syscall(libc::SYS_quotactl_fd, dir.as_raw_fd(), cmd, id, &mut q) } < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
    #[cfg(not(target_os = "linux"))]
    let result: io::Result<()> = {
        let _ = (cmd, dir);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    };
    if let Err(e) = result {
        if limit.is_none() && matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) {
            return Ok(None);
        }
        return Err(e.into());
    }
    Ok(Some(q))
}
fn open_dir(p: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(p)?)
}
fn filesystem() -> Result<File> {
    let path = root();
    if !path.is_absolute() || path.parent().is_none() || path.canonicalize()? != path {
        return Err(Fault::worker("XFS 根目录必须是专用绝对路径"));
    }
    let dir = open_dir(&path)?;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))?;
    let mount = info
        .lines()
        .find_map(|l| l.strip_prefix("mnt_id:"))
        .map(str::trim);
    let enforced = fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(|line| {
            line.split_whitespace().next() == mount
                && line.split_once(" - ").is_some_and(|(_, suffix)| {
                    suffix.starts_with("xfs ")
                        && suffix.split_whitespace().nth(2).is_some_and(|opts| {
                            opts.split(',').any(|s| matches!(s, "prjquota" | "pquota"))
                        })
                })
        });
    if !enforced {
        return Err(Fault::worker("工作盘要求 XFS 并启用 prjquota 强制配额"));
    }
    Ok(dir)
}
pub fn check() -> Result<()> {
    let dir = filesystem()?;
    if attr(&dir, None)?.project != 0 {
        return Err(Fault::worker("XFS 根目录不能属于其他项目"));
    }
    quota(&dir, 1, None)?;
    Ok(())
}
fn relative(p: &Path, base: &Path) -> Result<PathBuf> {
    let bad = || Fault::bad("非法项目目录");
    let raw = p.strip_prefix(base).map_err(|_| bad())?;
    let rel: PathBuf = raw.components().collect();
    if rel.as_os_str().is_empty()
        || rel.starts_with(ADMIN)
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(bad());
    }
    Ok(rel)
}
struct Project {
    root: File,
    marker: PathBuf,
    path: PathBuf,
}
impl Project {
    fn open(p: &Path, create: bool) -> Result<Self> {
        let base = root();
        let rel = relative(p, &base)?;
        let dir = filesystem()?;
        // 目录 flock 跨进程串行化分配、缩容及释放。查量只取共享锁。
        if create {
            dir.lock()?
        } else {
            dir.lock_shared()?
        }
        let admin = base.join(ADMIN);
        if create && !admin.try_exists()? {
            fs::create_dir(&admin)?;
            fs::set_permissions(&admin, fs::Permissions::from_mode(0o700))?;
            dir.sync_all()?;
        }
        if admin.try_exists()? && !admin.symlink_metadata()?.is_dir() {
            return Err(Fault::worker("项目记录目录不安全"));
        }
        let mut path = base;
        for part in rel.parent().unwrap().iter() {
            path.push(part);
            if !path.try_exists()? {
                if !create {
                    break;
                }
                fs::create_dir(&path)?;
                File::open(path.parent().unwrap())?.sync_all()?;
            }
            let folder = open_dir(&path)?;
            if folder.metadata()?.dev() != dir.metadata()?.dev()
                || attr(&folder, None)?.project != 0
            {
                return Err(Fault::worker("项目目录不能嵌套或跨盘"));
            }
        }
        let key = hex::encode(Sha256::digest(rel.as_os_str().as_encoded_bytes()));
        Ok(Self {
            root: dir,
            marker: admin.join(key),
            path: p.to_owned(),
        })
    }
    fn record(&self) -> Result<Option<(u32, u64)>> {
        if !self.marker.try_exists()? {
            return Ok(None);
        }
        let pair: (u32, u64) = serde_json::from_slice(&fs::read(&self.marker)?)?;
        if pair.0 == 0 {
            return Err(Fault::worker("项目记录无效"));
        }
        Ok(Some(pair))
    }
    fn allocate(&self, ino: u64) -> Result<u32> {
        let counter = self.marker.with_file_name("next");
        let mut id: u32 = if counter.try_exists()? {
            serde_json::from_slice(&fs::read(&counter)?)?
        } else {
            10000
        };
        // 先持久化高水位，即使限额生效前掉电也不把同一 ID 给两个目录。
        loop {
            if !(10000..i32::MAX as u32).contains(&id) {
                return Err(Fault::worker("XFS 项目编号耗尽"));
            }
            if quota(&self.root, id, None)?.is_none_or(|q| {
                q.blocks == 0
                    && q.inodes == 0
                    && q.used == 0
                    && q.files == 0
                    && q.soft_blocks == 0
                    && q.soft_inodes == 0
            }) {
                break;
            }
            id += 1;
        }
        super::atomic(&counter, &serde_json::json!(id + 1))?;
        super::atomic(&self.marker, &serde_json::json!([id, ino]))?;
        Ok(id)
    }
    fn owned(&self) -> Result<u32> {
        let (id, ino) = self
            .record()?
            .ok_or_else(|| Fault::conflict("目录不属于受管项目"))?;
        let dir = open_dir(&self.path)?;
        let meta = dir.metadata()?;
        let x = attr(&dir, None)?;
        if meta.dev() != self.root.metadata()?.dev()
            || meta.ino() != ino
            || x.project != id
            || x.flags & INHERIT == 0
        {
            return Err(Fault::conflict("项目目录归属不一致"));
        }
        Ok(id)
    }
}

pub fn create(p: &Path, mb: i64) -> Result<()> {
    configure(p, mb, true)
}
pub fn resize(p: &Path, mb: i64) -> Result<()> {
    configure(p, mb, false)
}

fn configure(p: &Path, mb: i64, create: bool) -> Result<()> {
    let blocks = u64::try_from(mb)
        .ok()
        .and_then(|n| n.checked_mul(MIB))
        .filter(|n| *n > 0)
        .ok_or_else(|| Fault::bad("工作盘容量无效"))?
        / 512;
    let project = Project::open(p, true)?;
    if create && !p.try_exists()? {
        fs::create_dir(p)?;
        // 项目记录引用目录 inode，必须先确保持久化目录项。
        File::open(p.parent().unwrap())?.sync_all()?;
    }
    let dir = open_dir(p)?;
    let meta = dir.metadata()?;
    let mut x = attr(&dir, None)?;
    if meta.dev() != project.root.metadata()?.dev() {
        return Err(Fault::conflict("工作盘跨越文件系统"));
    }
    let id = match project.record()? {
        Some((id, ino)) if ino == meta.ino() => id,
        None if create && x.project == 0 && fs::read_dir(p)?.next().is_none() => {
            project.allocate(meta.ino())?
        }
        _ => return Err(Fault::conflict("拒绝接管未登记或被替换的目录")),
    };
    let initial = x.project == 0;
    if initial {
        if !create || fs::read_dir(p)?.next().is_some() {
            return Err(Fault::conflict("未初始化的项目目录不为空"));
        }
    } else if x.project != id || x.flags & INHERIT == 0 {
        return Err(Fault::conflict("工作盘归属不一致"));
    }
    let old = quota(&project.root, id, None)?.unwrap_or_default();
    if old.used > blocks || old.files > INODES {
        return Err(Fault::conflict("工作盘配额小于实际用量"));
    }
    if old.blocks != blocks || old.inodes != INODES || old.soft_blocks != 0 || old.soft_inodes != 0
    {
        quota(&project.root, id, Some(blocks))?;
    }
    if initial {
        // 只在首次交付前初始化权限。重启和变配必须保留用户改过的目录权限。
        dir.set_permissions(fs::Permissions::from_mode(0o700))?;
        if unsafe { libc::fchown(dir.as_raw_fd(), 1000, 1000) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        x.project = id;
        x.flags |= INHERIT;
        attr(&dir, Some(x))?;
        dir.sync_all()?;
        File::open(p.parent().unwrap())?.sync_all()?;
    }
    if project.owned()? != id
        || !quota(&project.root, id, None)?
            .is_some_and(|q| q.blocks == blocks && q.inodes == INODES)
    {
        return Err(Fault::worker("工作盘项目配额回读不一致"));
    }
    Ok(())
}

pub fn space(p: &Path) -> Result<(u64, u64)> {
    let project = Project::open(p, false)?;
    let q = quota(&project.root, project.owned()?, None)?
        .filter(|q| q.blocks > 0 && q.inodes == INODES)
        .ok_or_else(|| Fault::worker("工作盘配额未生效"))?;
    Ok((q.blocks * 512, q.blocks.saturating_sub(q.used) * 512))
}
pub fn ready(p: &Path) -> bool {
    space(p).is_ok()
}

pub fn remove(p: &Path) -> Result<()> {
    let project = Project::open(p, true)?;
    let Some((id, ino)) = project.record()? else {
        if !p.try_exists()? {
            return Ok(());
        }
        return Err(Fault::conflict("拒绝删除未登记的项目目录"));
    };
    if p.try_exists()? {
        let dir = open_dir(p)?;
        let x = attr(&dir, None)?;
        // 初始化中途崩溃可能只留下空目录和记录，绝不递归删除此时新出现的无归属内容。
        if x.project == 0
            && dir.metadata()?.ino() == ino
            && dir.metadata()?.dev() == project.root.metadata()?.dev()
        {
            fs::remove_dir(p)?;
        } else {
            project.owned()?;
            // 同一 XFS 上的 bind mount 不会改变 st_dev，因此也要检查挂载表。
            let target = p
                .to_str()
                .ok_or_else(|| Fault::bad("非法工作盘路径"))?
                .replace('\\', "\\134")
                .replace(' ', "\\040")
                .replace('\t', "\\011")
                .replace('\n', "\\012");
            if fs::read_to_string("/proc/self/mountinfo")?
                .lines()
                .any(|line| {
                    line.split_whitespace()
                        .nth(4)
                        .is_some_and(|m| Path::new(m).starts_with(&target))
                })
            {
                return Err(Fault::conflict("项目下仍有活动挂载"));
            }
            fs::remove_dir_all(p)?;
        }
        File::open(p.parent().unwrap())?.sync_all()?;
    }
    // 记录最后删除。清目录后崩溃，重试仍可按原项目号释放配额。
    if quota(&project.root, id, None)?.is_some() {
        quota(&project.root, id, Some(0))?;
    }
    fs::remove_file(&project.marker)?;
    File::open(project.marker.parent().unwrap())?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abi_and_path_boundary() {
        assert_eq!(std::mem::size_of::<Attr>(), 28);
        assert_eq!(std::mem::size_of::<Quota>(), 112);
        assert_eq!(std::mem::offset_of!(Quota, used), 40);
        let base = Path::new("/srv/xfs");
        for p in [
            "/srv/xfs",
            "/srv/xfs/../escape",
            "/srv/xfs/.osb-projects/next",
            "/srv/xfs2/work",
        ] {
            assert!(relative(Path::new(p), base).is_err());
        }
        assert_eq!(
            relative(&base.join("work/id"), base).unwrap(),
            Path::new("work/id")
        );
    }

    #[test]
    #[ignore = "需要 Linux、CAP_SYS_ADMIN 及显式指定的隔离 XFS prjquota 根目录"]
    fn real_project_quota() {
        assert!(std::env::var_os("OPENSANDBOX_XFS_ROOT").is_some());
        check().unwrap();
        let temp = tempfile::tempdir_in(root()).unwrap();
        let p = temp.path().join("work");
        configure(&p, 16, true).unwrap();
        assert!(ready(&p));
        let project = Project::open(&p, false).unwrap();
        let id = project.owned().unwrap();
        let quota_before = quota(&project.root, id, None).unwrap().unwrap();
        assert_eq!(quota_before.inodes, INODES);
        drop(project);
        fs::write(p.join("kept"), vec![1u8; 2 * MIB as usize]).unwrap();
        File::open(p.join("kept")).unwrap().sync_all().unwrap();
        #[cfg(target_os = "linux")]
        {
            // 验证硬限由内核实际执行，不能只判断能否读回配额字段。
            let excess = File::create(p.join("over-limit")).unwrap();
            assert!(super::super::space(&root()).unwrap().1 > 32 * MIB);
            assert!(matches!(
                unsafe { libc::posix_fallocate(excess.as_raw_fd(), 0, (17 * MIB) as i64) },
                libc::EDQUOT | libc::ENOSPC
            ));
            drop(excess);
            fs::remove_file(p.join("over-limit")).unwrap();
        }
        fs::set_permissions(&p, fs::Permissions::from_mode(0o500)).unwrap();
        configure(&p, 16, true).unwrap();
        assert_eq!(p.metadata().unwrap().mode() & 0o777, 0o500);
        assert_eq!(fs::read(p.join("kept")).unwrap().len(), 2 * MIB as usize);
        let (total, free) = space(&p).unwrap();
        assert_eq!(total, 16 * MIB);
        assert!(total - free >= 2 * MIB);
        assert!(configure(&p, 1, false).is_err());
        configure(&p, 32, false).unwrap();
        assert_eq!(space(&p).unwrap().0, 32 * MIB);
        let ids = std::thread::scope(|s| {
            (0..8)
                .map(|n| {
                    let path = temp.path().join(format!("vol-{n}"));
                    s.spawn(move || {
                        configure(&path, 16, true).unwrap();
                        let id = Project::open(&path, false).unwrap().owned().unwrap();
                        remove(&path).unwrap();
                        id
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<std::collections::HashSet<_>>()
        });
        assert_eq!(ids.len(), 8);
        assert!(!ids.contains(&id));
        remove(&p).unwrap();
        remove(&p).unwrap();
        assert!(
            quota(&filesystem().unwrap(), id, None)
                .unwrap()
                .is_none_or(|q| q.blocks == 0 && q.inodes == 0)
        );
        let foreign = temp.path().join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("kept"), b"safe").unwrap();
        assert!(configure(&foreign, 16, true).is_err());
        assert!(remove(&foreign).is_err());
        assert_eq!(fs::read(foreign.join("kept")).unwrap(), b"safe");
        std::os::unix::fs::symlink(&foreign, temp.path().join("link")).unwrap();
        assert!(configure(&temp.path().join("link/sub"), 16, true).is_err());
    }
}
