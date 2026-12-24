//! 节点专属工作盘和 cgroup v2。路径只由服务生成的 ID 组成。
pub(crate) mod reclaim;
use crate::model::*;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use walkdir::WalkDir;

pub fn group(sid: &str) -> PathBuf {
    if crate::ack::inside() {
        return PathBuf::from("/sys/fs/cgroup");
    }
    Path::new("/sys/fs/cgroup").join(sid)
}
// PSI some 以百分比表示至少一个任务等待资源的时间。未启用 PSI 的节点沿用利用率策略。
pub fn pressure(sid: &str, file: &str) -> Option<f64> {
    let data = fs::read_to_string(group(sid).join(file)).ok()?;
    let some = data.lines().find(|line| line.starts_with("some "))?;
    some.split_whitespace()
        .find_map(|v| v.strip_prefix("avg10="))?
        .parse()
        .ok()
}

pub fn memory_high(sid: &str, current: i64, ceiling: i64) {
    // 留出 10% 供回收和扩容。到达预留上限后解除软限流，硬上限仍由 memory.max 兜底。
    let path = group(sid).join("memory.high");
    let high = if current < ceiling {
        ((current as u64 * MIB * 9 / 10) & !4095).to_string()
    } else {
        "max".into()
    };
    if fs::read_to_string(&path).is_ok_and(|v| v.trim() != high)
        && let Err(err) = fs::write(path, high)
    {
        tracing::warn!(%err, "memory.high unavailable");
    }
}

pub fn populated(sid: &str) -> bool {
    if crate::ack::enabled() {
        return crate::ack::populated(sid);
    }
    fs::read_to_string(group(sid).join("cgroup.events")).is_ok_and(|s| s.contains("populated 1"))
}
pub fn space(path: &Path) -> Result<(u64, u64)> {
    let p = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| Fault::bad("路径错误"))?;
    // statvfs 仅接受以 NUL 结尾的路径，结构体在系统调用成功后才初始化。
    let mut data = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(p.as_ptr(), data.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let v = unsafe { data.assume_init() };
    Ok((v.f_blocks * v.f_frsize, v.f_bavail * v.f_frsize))
}
pub fn mounted(p: &Path) -> bool {
    let Some(parent) = p.parent() else {
        return false;
    };
    match (p.symlink_metadata(), parent.metadata()) {
        (Ok(a), Ok(b)) => a.is_dir() && a.dev() != b.dev(),
        _ => false,
    }
}
fn run(c: &mut Command) -> Result<()> {
    let out = c.output()?;
    if out.status.success() {
        Ok(())
    } else {
        tracing::warn!(cmd=?c.get_program(),status=?out.status.code(),"disk command failed");
        Err(Fault::worker("节点存储操作失败"))
    }
}
pub fn mount(p: &Path, mb: i64) -> Result<()> {
    fs::create_dir_all(p)?;
    if mounted(p) {
        return Ok(());
    }
    run(Command::new("/usr/bin/mount")
        .args([
            "-t",
            "tmpfs",
            "-o",
            &format!("size={mb}m,nosuid,nodev,mode=0700,uid=1000,gid=1000,nr_inodes=16384"),
            "opensandbox",
        ])
        .arg(p))
}
pub fn remount(p: &Path, mb: i64) -> Result<()> {
    if !mounted(p) {
        return Err(Fault::worker("工作盘不在挂载状态"));
    }
    run(Command::new("/usr/bin/mount")
        .args(["-o", &format!("remount,nosuid,nodev,size={mb}m")])
        .arg(p))
}
pub fn detach(p: &Path) -> Result<()> {
    if mounted(p) {
        run(Command::new("/usr/bin/umount").arg("--").arg(p))?
    }
    Ok(())
}

pub fn bind_subdir(root: &Path, relative: &str, target: &Path) -> Result<()> {
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    };
    // 其他沙箱可能同时改名或替换目录。逐级固定目录描述符，不将客体可控的路径交给 runsc 重新解析。
    let open = |p: &Path| {
        File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(p)
            .map_err(|_| Fault::conflict("挂载子目录不存在或含有软链接"))
    };
    let mut dir = open(root)?;
    for part in relative.split('/') {
        if matches!(part, "" | "." | "..") {
            return Err(Fault::bad("挂载子路径需是卷内相对目录"));
        }
        dir = open(&Path::new(&format!("/proc/self/fd/{}", dir.as_raw_fd())).join(part))?;
    }
    fs::create_dir_all(target.parent().unwrap())?;
    // 每个实例独占锚点。遗留挂载必须先卸载，禁止叠挂掩盖上一份数据。
    fs::create_dir(target)?;
    let source = CString::new(format!("/proc/self/fd/{}", dir.as_raw_fd())).unwrap();
    let dest = CString::new(target.as_os_str().as_encoded_bytes()).unwrap();
    if unsafe {
        libc::mount(
            source.as_ptr(),
            dest.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
pub fn remove(p: &Path) -> Result<()> {
    if mounted(p) {
        return Err(Fault::worker("拒绝删除尚未卸载的工作盘"));
    }
    match fs::remove_dir_all(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
pub fn copy(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    if fs::read_dir(dst)?.next().is_some() {
        return Err(Fault::conflict("目标盘不为空"));
    }
    // 保留硬链接、稀疏文件和文件权限，不跟随客户软链，不跨过其他挂载。
    run(Command::new("/usr/bin/timeout")
        .args([
            "-k",
            "5s",
            "90s",
            "/usr/bin/cp",
            "-a",
            "--one-file-system",
            "--sparse=always",
            "--",
        ])
        .arg(src.join("."))
        .arg(dst))
}

// 跳过稀疏空洞。按固定块的位置与非零内容摘要，复制时零块转成空洞也能得到相同结果。
fn hash_file(path: &Path, length: u64, sum: &mut Sha256, start: Instant) -> Result<()> {
    use std::os::{fd::AsRawFd, unix::fs::FileExt};
    let file = File::open(path)?;
    let mut offset = 0;
    const BLOCK: u64 = 16384;
    let mut buf = [0u8; BLOCK as usize];
    while offset < length {
        if start.elapsed() > Duration::from_secs(90) {
            return Err(Fault::worker("快照校验耗时超限"));
        }
        let range = unsafe { libc::lseek(file.as_raw_fd(), offset as i64, libc::SEEK_DATA) };
        if range < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                break;
            }
            if err.raw_os_error() != Some(libc::EINVAL) {
                return Err(err.into());
            }
        } else {
            offset = (range as u64 / BLOCK) * BLOCK;
        }
        let data = &mut buf[..(length - offset).min(BLOCK) as usize];
        file.read_exact_at(data, offset)?;
        if data.iter().any(|x| *x != 0) {
            sum.update(offset.to_le_bytes());
            sum.update(data);
        }
        offset += BLOCK;
    }
    sum.update(u64::MAX.to_le_bytes());
    Ok(())
}
pub fn manifest(dir: &Path, sid: &str, generation: u64, image: &str) -> Result<V> {
    let mut sum = Sha256::new();
    let mut bytes = 0;
    let start = Instant::now();
    let mut seen = HashMap::new();
    for item in WalkDir::new(dir)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name()
    {
        let item = item.map_err(|_| Fault::worker("遍历快照失败"))?;
        let path = item.path();
        let relative = path.strip_prefix(dir).unwrap();
        if relative == Path::new("manifest") {
            continue;
        }
        let meta = path.symlink_metadata()?;
        sum.update(relative.as_os_str().as_encoded_bytes());
        sum.update([0]);
        sum.update(meta.mode().to_le_bytes());
        sum.update(meta.uid().to_le_bytes());
        sum.update(meta.gid().to_le_bytes());
        // 只处理已停写的普通文件和链接目标。FIFO、设备节点都不能打开。
        if meta.is_file() {
            sum.update(meta.len().to_le_bytes());
            if let Some(other) = seen.get(&(meta.dev(), meta.ino())) {
                sum.update(b"link");
                sum.update(other);
                sum.update([0]);
            } else {
                seen.insert(
                    (meta.dev(), meta.ino()),
                    relative.as_os_str().as_encoded_bytes().to_vec(),
                );
                sum.update(b"file");
                hash_file(path, meta.len(), &mut sum, start)?;
                bytes += meta.blocks() * 512;
            }
        } else if meta.is_symlink() {
            sum.update(fs::read_link(path)?.as_os_str().as_encoded_bytes());
            sum.update([0]);
        }
    }
    Ok(
        json!({"format":2,"image":image,"sid":sid,"generation":generation,"sha256":hex::encode(sum.finalize()),"bytes":bytes}),
    )
}
pub fn atomic(path: &Path, obj: &V) -> Result<()> {
    use io::Write;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(&serde_json::to_vec(obj)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

fn read(p: &Path) -> Result<u64> {
    fs::read_to_string(p)?
        .split_whitespace()
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| Fault::worker("无法读取资源限制"))
}
fn counter(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|line| {
            let (k, v) = line.split_once(' ')?;
            if k == key { v.parse().ok() } else { None }
        })
        .unwrap_or(0)
}
pub fn usage(sid: &str, work: &Path) -> Result<Stats> {
    if crate::ack::enabled() {
        return crate::ack::usage(sid);
    }
    if !mounted(work) {
        return Err(Fault::worker("工作盘未挂载"));
    }
    let cg = group(sid);
    let cpu = fs::read_to_string(cg.join("cpu.stat"))?;
    let (size, free) = space(work)?;
    let events = fs::read_to_string(cg.join("memory.events"))?;
    let memstat = fs::read_to_string(cg.join("memory.stat"))?;
    let raw = read(&cg.join("memory.current"))?;
    // ACK 计入了容器镜像读缓存。只减去可回收的非活跃文件页，tmpfs 及共享内存仍算实际占用。
    let reclaimable = if crate::ack::inside() {
        counter(&memstat, "inactive_file")
            .min(counter(&memstat, "file").saturating_sub(counter(&memstat, "shmem")))
    } else {
        0
    };
    Ok(Stats {
        shape: Shape {
            cpu: read(&cg.join("cpu.max"))? as f64 / 100000.,
            memory: (read(&cg.join("memory.max"))? / MIB) as i64,
            disk: (size / MIB) as i64,
        },
        memory_bytes: raw.saturating_sub(reclaimable),
        memory_cache: counter(&memstat, "file"),
        disk_bytes: size - free,
        cpu_usec: counter(&cpu, "usage_usec"),
        oom: counter(&events, "oom_kill"),
        pids: read(&cg.join("pids.current"))?,
        pids_limit: read(&cg.join("pids.max"))?,
        throttled_usec: counter(&cpu, "throttled_usec"),
    })
}

// 按 MiB 向上取整，控制台预估和挂起后最终准入使用相同下界。
pub fn minimum(used: &Stats) -> Shape {
    Shape {
        cpu: 0.25,
        disk: (used.disk_bytes.div_ceil(MIB) as i64 + 1).max(16),
        memory: (used.memory_bytes.div_ceil(MIB) as i64 + 32).max(128),
    }
}
pub fn fits(old: Shape, target: Shape, used: &Stats) -> Result<()> {
    let floor = minimum(used);
    if target.disk < old.disk && target.disk < floor.disk {
        return Err(Fault::conflict(
            "工作盘缩容需保留至少 1 MiB 空闲空间，请先清理数据",
        ));
    }
    if target.memory < old.memory && target.memory < floor.memory {
        return Err(Fault::conflict(
            "当前内存占用过高，缩容需为运行时预留 32 MiB",
        ));
    }
    Ok(())
}
pub(super) fn apply_limits(sid: &str, work: &Path, target: Shape) -> Result<Stats> {
    let cg = group(sid);
    // 调用方已通过运行时挂起 guest，再测量、变配并回读，消除客户并发写入窗口。
    let actual = usage(sid, work)?;
    let old = actual.shape;
    fits(old, target, &actual)?;
    let apply = |from: Shape, to: Shape| -> Result<Stats> {
        if from.disk != to.disk {
            remount(work, to.disk)?
        }
        if from.cpu != to.cpu {
            fs::write(
                cg.join("cpu.max"),
                format!("{} 100000", (to.cpu * 100000.) as i64),
            )?
        }
        if from.memory != to.memory {
            fs::write(cg.join("memory.max"), (to.memory as u64 * MIB).to_string())?
        }
        let result = usage(sid, work)?;
        if result.shape != to {
            return Err(Fault::worker("变配回读不一致"));
        }
        Ok(result)
    };
    let result = apply(old, target);
    if result.is_err() {
        apply(usage(sid, work)?.shape, old)?;
    }
    result
}
