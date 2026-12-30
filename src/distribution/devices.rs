//! 每个共享域独立持有设备。dm-verity 始终在最上层，切换底层时不卸载 EROFS。
use super::{Pack, check_digest, check_scope, transport};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    sync::{LazyLock, mpsc},
    time::{Duration, Instant},
};

static HYDRATED: AtomicU64 = AtomicU64::new(0);
pub(super) fn hydration_bytes() -> u64 {
    HYDRATED.load(Ordering::Relaxed)
}

static LIMIT: AtomicU64 = AtomicU64::new(30);
pub(super) fn set_limit(percent: u64) {
    LIMIT.store(percent.min(100), Ordering::Relaxed)
}
fn rate(link_mbps: u64, percent: u64) -> u64 {
    link_mbps.clamp(1, 1_000_000) * 125_000 * percent.min(100) / 100
}

// 一个节点只用一条后台读写队列，按包轮转。令牌在读取前扣除，前台直读不进队列。
struct CopyJob {
    work: PathBuf,
    source: PathBuf,
    clone: PathBuf,
    end: u64,
    offset: u64,
    lease: File,
}
const READ_SIZE: usize = 256 * 1024;
const WINDOW: usize = 4 * READ_SIZE;
static COPIES: LazyLock<mpsc::Sender<CopyJob>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<CopyJob>();
    std::thread::spawn(move || {
        let link = std::env::var("OPENSANDBOX_LINK_MBPS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1000);
        let mut queue = std::collections::VecDeque::new();
        let mut next = Instant::now();
        while let Some(mut job) = queue.pop_front().or_else(|| rx.recv().ok()) {
            queue.extend(rx.try_iter());
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            // 在相邻窗口间为命令和启动让出带宽，避免持续流量让大包永远无法回填。
            let bps = rate(link, LIMIT.load(Ordering::Relaxed)) / super::background_divisor();
            if bps == 0 {
                queue.clear();
                continue;
            }
            // 约 50 ms 一个预算，最小按 4K 块收费；慢链路会延长两次读取的间隔。
            let n = ((bps / 20) & !4095)
                .clamp(4096, WINDOW as u64)
                .min(job.end - job.offset);
            next = Instant::now() + Duration::from_secs_f64(n as f64 / bps as f64);
            match job.step(n as usize) {
                Ok(true) => queue.push_back(job),
                Ok(false) => {}
                Err(e) => tracing::warn!(error=%e,"镜像回填中断，等待巡检续传"),
            }
        }
    });
    tx
});
impl CopyJob {
    fn step(&mut self, n: usize) -> Result<bool> {
        // 整区写入 clone，内核只更新对应位图，无需再次从源复制。直接 I/O 避免预读挤占带宽。
        ensure!(
            n > 0 && n <= WINDOW && n.is_multiple_of(4096) && self.offset + n as u64 <= self.end
        );
        let mut storage = vec![0u8; n + 4095];
        let start = storage.as_ptr().align_offset(4096);
        let buf = &mut storage[start..start + n];
        let mut read = File::options();
        let mut write = File::options();
        #[cfg(target_os = "linux")]
        {
            read.custom_flags(libc::O_DIRECT);
            write.custom_flags(libc::O_DIRECT);
        }
        {
            let src = read.read(true).open(&self.source)?;
            // 最多四个独立的 NBD 读取共享一个对齐窗口。全部到齐再顺序提交，单次失败不推进游标。
            std::thread::scope(|scope| -> Result<()> {
                let mut readers = Vec::with_capacity(4);
                for (i, chunk) in buf.chunks_mut(READ_SIZE).enumerate() {
                    let offset = self.offset + (i * READ_SIZE) as u64;
                    let src = &src;
                    readers.push(
                        std::thread::Builder::new()
                            .spawn_scoped(scope, move || src.read_exact_at(chunk, offset))?,
                    );
                }
                for reader in readers {
                    reader
                        .join()
                        .map_err(|_| anyhow::anyhow!("prefetch thread failed"))??;
                }
                Ok(())
            })?;
        }
        // 远端慢读期间不占挂载锁。下盘前排除卸载、源切换和提升为本地盘。
        let guard = File::open(self.work.join("lock"))?;
        guard.lock()?;
        if LIMIT.load(Ordering::Relaxed) == 0
            || !self.work.join("copy.lock").try_exists()?
            || self.lease.metadata()?.ino() != self.work.join("copy.lock").metadata()?.ino()
            || !self.source.exists()
            || !self.work.join("bitmap").exists()
        {
            return Ok(false);
        }
        let dst = write.write(true).open(&self.clone)?;
        dst.write_all_at(buf, self.offset)?;
        dst.sync_data()?;
        HYDRATED.fetch_add(n as u64, Ordering::Relaxed);
        self.offset += n as u64;
        fs::write(self.work.join("cursor"), self.offset.to_string())?;
        Ok(self.offset < self.end)
    }
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new("timeout")
        .args(["-k", "3", "30", program])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
fn path(p: &Path) -> Result<&str> {
    p.to_str().context("invalid cache path")
}
fn lock(p: &Path) -> Result<File> {
    let f = File::options().create(true).append(true).open(p)?;
    f.lock()?;
    Ok(f)
}
fn matches_digest(mut file: File, digest: &str) -> Result<bool> {
    use std::io::Read;
    let mut buf = vec![0u8; 1 << 20];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()) == digest)
}
fn stamp(m: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    )
}

// 节点只用一个 SHA 计算线程。队列满时由下一轮巡检重试，避免占用心跳或长期持有待回收文件。
struct VerifyJob {
    work: PathBuf,
    path: PathBuf,
    file: File,
    before: String,
    digest: String,
    lease: File,
}
static CHECKS: LazyLock<mpsc::SyncSender<VerifyJob>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel::<VerifyJob>(1);
    std::thread::spawn(move || {
        for job in rx {
            if let Err(e) = job.run() {
                tracing::warn!(error=%e,"镜像校验未完成，等待巡检重试");
            }
        }
    });
    tx
});
impl VerifyJob {
    fn run(self) -> Result<()> {
        // 校验期间不持有挂载锁。即使 GC 删除文件，已打开的 fd 也不可能读到新一代 inode。
        self.file.sync_all()?;
        let valid = matches_digest(self.file.try_clone()?, &self.digest)?;
        let guard = File::open(self.work.join("lock"))?;
        guard.lock()?;
        let lease = self.work.join("verify.lock");
        if !lease.try_exists()?
            || self.lease.metadata()?.ino() != lease.metadata()?.ino()
            || self.before != stamp(&self.file.metadata()?)
            || self.before != stamp(&self.path.symlink_metadata()?)
        {
            return Ok(());
        }
        if !valid && self.path == self.work.join("data") {
            fs::write(self.work.join("invalid"), "1")?;
        }
        let mark = if valid {
            self.before
        } else {
            format!("bad:{}", self.before)
        };
        fs::write(self.work.join("verified"), mark)?;
        Ok(())
    }
}
fn loop_for(file: &Path) -> Result<Option<String>> {
    let out = run("losetup", &["-j", path(file)?, "-n", "-O", "NAME"])?;
    ensure!(out.lines().count() <= 1, "ambiguous loop device");
    Ok((!out.is_empty()).then_some(out))
}
fn attach(file: &Path, ro: bool) -> Result<String> {
    let mut args = vec!["--find", "--show"];
    if ro {
        args.push("--read-only")
    }
    args.push(path(file)?);
    run("losetup", &args)
}
fn detach(file: &Path) -> Result<()> {
    if file.exists()
        && let Some(dev) = loop_for(file)?
    {
        run("losetup", &["-d", &dev])?;
    }
    Ok(())
}
fn wait_for(mut ready: impl FnMut() -> bool) -> Result<()> {
    for _ in 0..200 {
        if ready() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    bail!("device transition timed out")
}

struct Device<'a> {
    p: &'a Pack,
    work: PathBuf,
    local: PathBuf,
    tree: PathBuf,
    target: PathBuf,
    source: String,
    clone: String,
    top: String,
    socket: String,
    _guard: File,
}
impl<'a> Device<'a> {
    fn new(dir: &Path, p: &'a Pack) -> Result<Self> {
        for id in [&p.id, &p.verity, &p.root] {
            check_digest(id)?
        }
        ensure!(
            p.bytes > 0 && p.bytes.is_multiple_of(4096),
            "invalid pack size"
        );
        ensure!(dir.is_absolute(), "absolute cache path required");
        let work = dir.join("devices").join(&p.id);
        let target = dir.join("mounts").join(&p.id);
        for d in [
            &dir.join("devices"),
            &dir.join("mounts"),
            &work,
            &target,
            &dir.join("packs"),
            &dir.join("verity"),
        ] {
            fs::create_dir_all(d)?;
            ensure!(d.symlink_metadata()?.is_dir(), "unexpected cache directory");
        }
        for name in [
            "lock",
            "data",
            "bitmap",
            "nbd",
            "server.pid",
            "invalid",
            "verified",
            "cursor",
            "copy.lock",
            "verify.lock",
        ] {
            ensure!(!work.join(name).is_symlink(), "unexpected cache link");
        }
        let guard = lock(&work.join("lock"))?;
        let local = dir.join(format!("packs/{}.erofs", p.id));
        let tree = dir.join(format!("verity/{}.verity", p.verity));
        ensure!(
            !local.is_symlink() && !tree.is_symlink(),
            "unexpected pack link"
        );
        let key = hex::encode(Sha256::digest(work.as_os_str().as_encoded_bytes()));
        Ok(Self {
            p,
            local,
            tree,
            source: format!("osb-s-{key}"),
            clone: format!("osb-c-{key}"),
            top: format!("osb-v-{key}"),
            socket: format!("/run/osb-nbd/{key}.sock"),
            target,
            work,
            _guard: guard,
        })
    }
    fn mounted(&self) -> Result<bool> {
        let dev = self.target.metadata()?.dev();
        if dev == self.target.parent().unwrap().metadata()?.dev() {
            return Ok(false);
        }
        ensure!(
            dev == fs::metadata(format!("/dev/mapper/{}", self.top))?.rdev(),
            "unexpected pack mount"
        );
        let status = run("dmsetup", &["status", &self.top])?;
        if !verity_valid(&status, self.p.bytes) {
            fs::write(self.work.join("invalid"), "1")?;
            bail!("verity rejected pack");
        }
        Ok(true)
    }
    fn data(&self) -> PathBuf {
        self.work.join("data")
    }
    fn bitmap(&self) -> PathBuf {
        self.work.join("bitmap")
    }
    fn verified(&self, path: &Path, blocking: bool) -> Result<Option<String>> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() == self.p.bytes,
            "invalid local pack"
        );
        let before = stamp(&meta);
        if let Ok(mark) = fs::read_to_string(self.work.join("verified")) {
            if mark == before {
                return Ok(Some(before));
            }
            ensure!(
                mark != format!("bad:{before}"),
                "distribution digest mismatch"
            );
        }
        if blocking {
            // 本地挂载须先验完整包。已持有包锁，不能等待同样需要该锁提交结果的后台任务。
            let valid = matches_digest(file, &self.p.id)?;
            ensure!(
                stamp(&path.symlink_metadata()?) == before,
                "pack changed during verification"
            );
            if !valid {
                fs::write(self.work.join("verified"), format!("bad:{before}"))?;
                bail!("distribution digest mismatch");
            }
            fs::write(self.work.join("verified"), &before)?;
            return Ok(Some(before));
        }
        let lease = File::options()
            .create(true)
            .append(true)
            .open(self.work.join("verify.lock"))?;
        match lease.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(()) => {}
        }
        let job = VerifyJob {
            work: self.work.clone(),
            path: path.to_owned(),
            file,
            before,
            digest: self.p.id.clone(),
            lease,
        };
        match CHECKS.try_send(job) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => Ok(None),
            Err(mpsc::TrySendError::Disconnected(_)) => bail!("verification queue unavailable"),
        }
    }
    // 增删硬链会改变 ctime。只在持有包锁且内容时间和实际 inode 保持不变时续用校验结果。
    fn refresh_link(&self, prior: &fs::Metadata) -> Result<()> {
        let now = self.local.symlink_metadata()?;
        ensure!(
            prior.dev() == now.dev()
                && prior.ino() == now.ino()
                && prior.len() == now.len()
                && prior.mtime() == now.mtime()
                && prior.mtime_nsec() == now.mtime_nsec(),
            "pack changed during publication"
        );
        fs::write(self.work.join("verified"), stamp(&now))?;
        Ok(())
    }
    fn require_local(&self) -> Result<()> {
        ensure!(
            !self.work.join("invalid").try_exists()?,
            "verity rejected pack"
        );
        ensure!(
            !Path::new("/dev/mapper").join(&self.source).try_exists()?,
            "镜像仍使用按需挂载，请排空后清理旧挂载"
        );
        let meta = self.local.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() == self.p.bytes,
            "缺少有效的本地内容包"
        );
        Ok(())
    }
    // 已持有包锁且旧映射全部拆除。接管未完成的按需缓存时先核对实际内容，
    // 不能把已预分配到完整长度的半包当作有效文件，也不能同时占用两份容量。
    fn materialize(&self, scope: &str) -> Result<()> {
        let data = self.data();
        if data.try_exists()? {
            let prior = data.symlink_metadata()?;
            ensure!(prior.is_file(), "invalid clone target");
            if prior.len() == self.p.bytes && matches_digest(File::open(&data)?, &self.p.id)? {
                ensure!(
                    stamp(&data.symlink_metadata()?) == stamp(&prior),
                    "clone target changed"
                );
                File::open(&data)?.sync_all()?;
                fs::hard_link(&data, &self.local)?;
                fs::remove_file(&data)?;
                self.refresh_link(&prior)?;
                File::open(self.local.parent().unwrap())?.sync_all()?;
            }
        }
        let missing = !self.local.try_exists()?;
        if missing {
            // 明确禁用源站时，保留仍可在按需模式续传的进度。
            transport::require_origin()?;
        }
        for stale in [
            data,
            self.bitmap(),
            self.work.join("cursor"),
            self.work.join("invalid"),
        ] {
            if stale.try_exists()? {
                fs::remove_file(stale)?;
            }
        }
        if missing {
            let key = format!("distribution/v2/{scope}/packs/{}.erofs", self.p.id);
            let meta = transport::fetch_object(&key, &self.local, &self.p.id, self.p.bytes)?;
            self.refresh_link(&meta)?;
        }
        Ok(())
    }
    fn prepare(&self) -> Result<()> {
        // 目标盘缺失时旧位图无效。先清位图，再预留全部空间，避免运行中 ENOSPC。
        let data = self.data();
        let bitmap = self.bitmap();
        let fresh = !data.try_exists()?
            || !bitmap.try_exists()?
            || data.metadata()?.len() != self.p.bytes
            || bitmap.metadata()?.len() != 16 << 20
            || self.work.join("invalid").try_exists()?;
        if fresh {
            if bitmap.exists() {
                fs::remove_file(&bitmap)?;
            }
            if data.exists() {
                fs::remove_file(&data)?;
            }
            let _ = fs::remove_file(self.work.join("invalid"));
            let _ = fs::remove_file(self.work.join("cursor"));
        }
        // 新包预留不足时归还本次申请，已有断点不能因临时磁盘压力被删除。
        let reserve = (|| -> Result<()> {
            for (file, size) in [(&data, self.p.bytes), (&bitmap, 16 << 20)] {
                run("fallocate", &["-l", &size.to_string(), path(file)?])?;
                let f = File::open(file)?;
                ensure!(f.metadata()?.len() == size, "invalid device size");
                f.sync_all()?;
            }
            File::open(&self.work)?.sync_all()?;
            Ok(())
        })();
        if fresh && reserve.is_err() {
            let _ = fs::remove_file(&bitmap);
            let _ = fs::remove_file(&data);
        }
        reserve
    }
    fn schedule(&self, progress: u64) -> Result<()> {
        let lease = File::options()
            .create(true)
            .append(true)
            .open(self.work.join("copy.lock"))?;
        match lease.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(()) => {}
        }
        // 位图是最终依据。游标持久化落后时允许重写，绝不跳过未确认的区间。
        let offset = fs::read_to_string(self.work.join("cursor"))
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n <= progress && n.is_multiple_of(4096))
            .unwrap_or(0);
        COPIES
            .send(CopyJob {
                work: self.work.clone(),
                source: Path::new("/dev/mapper").join(&self.source),
                clone: Path::new("/dev/mapper").join(&self.clone),
                end: self.p.bytes,
                offset,
                lease,
            })
            .map_err(|_| anyhow::anyhow!("copy queue unavailable"))
    }
    fn pidfile(&self) -> PathBuf {
        self.work.join("server.pid")
    }
    fn owns(&self, pid: u32, program: &str) -> bool {
        let root = format!("/proc/{pid}");
        fs::read_link(format!("{root}/exe")).is_ok_and(|p| p.ends_with(program))
            && fs::read(format!("{root}/cmdline"))
                .is_ok_and(|s| s.split(|b| *b == 0).any(|a| a == self.socket.as_bytes()))
    }
    fn connect(&self, scope: &str) -> Result<String> {
        let url = transport::source(scope, self.p)?;
        let endpoint = url::Url::parse(&url)?;
        ensure!(
            endpoint.scheme() == "http" && endpoint.host_str() == Some("127.0.0.1"),
            "invalid range service"
        );
        fs::create_dir_all("/run/osb-nbd")?;
        fs::set_permissions("/run/osb-nbd", fs::Permissions::from_mode(0o700))?;
        let _allocation = lock(Path::new("/run/osb-nbd/allocate"))?;
        let n = (0..4096)
            .find(|n| {
                Path::new(&format!("/dev/nbd{n}")).exists()
                    && fs::read_to_string(format!("/sys/block/nbd{n}/size"))
                        .is_ok_and(|v| v.trim() == "0")
                    && !Path::new(&format!("/sys/block/nbd{n}/pid")).exists()
                    && fs::read_dir(format!("/sys/block/nbd{n}/holders"))
                        .is_ok_and(|mut h| h.next().is_none())
            })
            .context("no free nbd")?;
        let dev = format!("/dev/nbd{n}");
        fs::write(self.work.join("nbd"), n.to_string())?;
        // 命令行和日志都不能携带凭证。固定脚本从私有文件读取，禁用代理和跳转。
        let ok = Command::new("nbdkit")
            .args([
                "-r",
                "-t",
                "8",
                "-U",
                &self.socket,
                "-P",
                path(&self.pidfile())?,
                "curl",
                &url,
                "header-script=cat -- \"$OSB_HEADER\"",
                "followlocation=false",
                "proxy=",
                "timeout=20",
            ])
            .env("OSB_HEADER", transport::header()?)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(ok.success(), "nbdkit startup failed");
        wait_for(|| self.pidfile().exists() && Path::new(&self.socket).exists())?;
        let ok = Command::new("timeout")
            .args([
                "-k",
                "3",
                "30",
                "nbd-client",
                "-unix",
                &self.socket,
                &dev,
                "-nonetlink",
                "-readonly",
                "-timeout",
                "25",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(ok.success(), "nbd-client failed");
        wait_for(|| self.client(n).is_some())?;
        ensure!(
            run("blockdev", &["--getsize64", &dev])? == self.p.bytes.to_string(),
            "wrong nbd size"
        );
        Ok(dev)
    }
    fn client(&self, n: u32) -> Option<u32> {
        let pid = fs::read_to_string(format!("/sys/block/nbd{n}/pid"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        self.owns(pid, "nbd-client").then_some(pid)
    }
    fn disconnect(&self) -> Result<()> {
        // 重启后设备号和 PID 均可复用，只有持有本包私有 socket 的进程才允许回收。
        let marker = self.work.join("nbd");
        if let Ok(s) = fs::read_to_string(&marker) {
            let n = s.parse::<u32>()?;
            if self.client(n).is_some() {
                run("nbd-client", &["-d", &format!("/dev/nbd{n}")])?;
                wait_for(|| self.client(n).is_none())?;
            }
            fs::remove_file(marker)?;
        }
        if let Ok(s) = fs::read_to_string(self.pidfile()) {
            let pid = s.trim().parse::<u32>()?;
            if self.owns(pid, "nbdkit") {
                run("kill", &["-TERM", &pid.to_string()])?;
                if wait_for(|| !self.owns(pid, "nbdkit")).is_err() && self.owns(pid, "nbdkit") {
                    // 已断开的只读服务可能停在阻塞的后端，不能永远卡住后续恢复。
                    run("kill", &["-KILL", &pid.to_string()])?;
                    wait_for(|| !self.owns(pid, "nbdkit"))?;
                }
            }
            if self.pidfile().exists() {
                fs::remove_file(self.pidfile())?;
            }
        }
        if Path::new(&self.socket).exists() {
            fs::remove_file(&self.socket)?;
        }
        Ok(())
    }
    fn source_table(&self, dev: &str) -> String {
        format!("0 {} linear {dev} 0", self.p.bytes / 512)
    }
    fn source_ready(&self) -> bool {
        let pid = fs::read_to_string(self.pidfile())
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        let slot = fs::read_to_string(self.work.join("nbd"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        let Some(n) = slot else { return false };
        if !pid.is_some_and(|pid| self.owns(pid, "nbdkit")) || self.client(n).is_none() {
            return false;
        }
        // 进程可能在新 NBD 已经启动、旧映射尚未切换时崩溃，必须核对实际内核映射。
        let Ok(dev) = fs::read_to_string(format!("/sys/block/nbd{n}/dev")) else {
            return false;
        };
        run("dmsetup", &["table", &self.source]).is_ok_and(|s| s == self.source_table(dev.trim()))
    }
    fn heal(&self, scope: &str) -> Result<()> {
        if self.source_ready() {
            return Ok(());
        }
        ensure!(
            Path::new(&format!("/dev/mapper/{}", self.source)).exists(),
            "missing clone source mapping"
        );
        // 只换只读源的 linear 表，避免两个 clone 同时打开相同的元数据盘。
        self.disconnect()?;
        let dev = self.connect(scope)?;
        run(
            "dmsetup",
            &[
                "reload",
                &self.source,
                "--readonly",
                "--table",
                &self.source_table(&dev),
            ],
        )?;
        run("dmsetup", &["resume", &self.source])?;
        ensure!(self.source_ready(), "nbd replacement did not activate");
        tracing::info!(source=%self.source, "镜像分发只读源已重新连接");
        Ok(())
    }
    fn setup(&self, scope: &str) -> Result<()> {
        // trust::load 已校验树文件。内核与 P2P 读取都独立沿哈希树回溯到签名根。
        let sectors = self.p.bytes / 512;
        let local = !super::lazy();
        if local {
            self.materialize(scope)?;
        }
        let data = if local || self.local.try_exists()? {
            // 只有按需模式可先由 verity 逐块验证，后台整包校验完成前禁止对外共享。
            self.verified(&self.local, local)?;
            attach(&self.local, true)?
        } else {
            self.prepare()?;
            let nbd = self.connect(scope)?;
            run(
                "dmsetup",
                &[
                    "create",
                    &self.source,
                    "--readonly",
                    "--table",
                    &self.source_table(&nbd),
                ],
            )?;
            let src = format!("/dev/mapper/{}", self.source);
            let meta = attach(&self.bitmap(), false)?;
            let dst = attach(&self.data(), false)?;
            let table = format!("0 {sectors} clone {meta} {dst} {src} 8 1 no_hydration");
            run("dmsetup", &["create", &self.clone, "--table", &table])?;
            format!("/dev/mapper/{}", self.clone)
        };
        let tree = attach(&self.tree, true)?;
        let table = format!(
            "0 {sectors} verity 1 {data} {tree} 4096 4096 {} 0 sha256 {} -",
            self.p.bytes / 4096,
            self.p.root
        );
        run(
            "dmsetup",
            &["create", &self.top, "--readonly", "--table", &table],
        )?;
        run(
            "mount",
            &[
                "-t",
                "erofs",
                "-o",
                "ro,nodev,nosuid,noexec",
                &format!("/dev/mapper/{}", self.top),
                path(&self.target)?,
            ],
        )?;
        Ok(())
    }
    fn cleanup(&self) -> Result<()> {
        // 先撤销旧任务的 inode 租约，再拆设备。同一摘要被重新挂载时，晚到的旧读取也无法写入。
        for name in ["copy.lock", "verify.lock"] {
            let lease = self.work.join(name);
            if lease.try_exists()? {
                fs::remove_file(lease)?;
            }
        }
        for name in [&self.top, &self.clone, &self.source] {
            if Path::new(&format!("/dev/mapper/{name}")).exists() {
                run("dmsetup", &["remove", "--retry", name])?;
            }
        }
        self.disconnect()?;
        for file in [
            self.bitmap(),
            self.data(),
            self.local.clone(),
            self.tree.clone(),
        ] {
            detach(&file)?;
        }
        if self.local.exists() && self.data().exists() {
            let prior = self.local.symlink_metadata()?;
            let verified =
                fs::read_to_string(self.work.join("verified")).is_ok_and(|s| s == stamp(&prior));
            fs::remove_file(self.data())?;
            if verified {
                self.refresh_link(&prior)?;
            }
            if self.bitmap().exists() {
                fs::remove_file(self.bitmap())?;
            }
        }
        Ok(())
    }
    fn promote(&self, linear: bool, verified: &str) -> Result<()> {
        let data = self.data();
        if !linear {
            let dst = loop_for(&data)?.context("missing destination")?;
            // resume 原子交换映射，已打开的 verity 和上层挂载不变；失败保留源设备。
            let table = format!("0 {} linear {dst} 0", self.p.bytes / 512);
            run(
                "dmsetup",
                &["reload", &self.clone, "--readonly", "--table", &table],
            )?;
            run("dmsetup", &["resume", &self.clone])?;
        }
        ensure!(
            run("dmsetup", &["status", &self.clone])?
                .split_whitespace()
                .nth(2)
                == Some("linear"),
            "local mapping not active"
        );
        if Path::new(&format!("/dev/mapper/{}", self.source)).exists() {
            run("dmsetup", &["remove", "--retry", &self.source])?;
        }
        self.disconnect()?;
        detach(&self.bitmap())?;
        let prior = data.symlink_metadata()?;
        ensure!(stamp(&prior) == verified, "pack changed before publication");
        fs::hard_link(data, &self.local)?;
        self.refresh_link(&prior)?;
        File::open(self.local.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}
pub(super) fn mounted_objects(dir: &Path, pack: &Pack) -> Result<Option<Vec<String>>> {
    let d = Device::new(dir, pack)?;
    // 只认属于当前域、设备号匹配且通过 dm-verity 的只读 EROFS。普通目录不可作为内容索引。
    if !d.mounted()? || d.work.join("invalid").exists() {
        return Ok(None);
    }
    let mut objects = Vec::new();
    for entry in fs::read_dir(&d.target)? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        check_digest(&id)?;
        ensure!(entry.file_type()?.is_file(), "invalid EROFS content object");
        objects.push(id);
    }
    objects.sort_unstable();
    Ok(Some(objects))
}

pub(super) fn verify_local(dir: &Path, pack: &Pack) -> Result<()> {
    let d = Device::new(dir, pack)?;
    d.require_local()?;
    d.verified(&d.local, true)?;
    Ok(())
}
pub(super) fn mount(dir: &Path, scope: &str, pack: &Pack) -> Result<()> {
    check_scope(scope)?;
    ensure!(dir.ends_with(scope), "scope mismatch");
    let d = Device::new(dir, pack)?;
    if d.mounted()? {
        if !super::lazy() {
            d.require_local()?;
        } else if !d.local.exists() && Path::new(&format!("/dev/mapper/{}", d.source)).exists() {
            d.heal(scope)?;
        }
        return Ok(());
    }
    d.cleanup()?;
    if let Err(err) = d.setup(scope) {
        if !d.mounted().unwrap_or(true) {
            let _ = d.cleanup();
        }
        return Err(err);
    }
    Ok(())
}
pub(super) fn unmount(dir: &Path, pack: &Pack) -> Result<()> {
    let d = Device::new(dir, pack)?;
    if d.target.metadata()?.dev() != d.target.parent().unwrap().metadata()?.dev() {
        ensure!(
            d.target.metadata()?.dev() == fs::metadata(format!("/dev/mapper/{}", d.top))?.rdev(),
            "unexpected pack mount"
        );
        run("umount", &[path(&d.target)?])?;
    }
    d.cleanup()
}
pub(super) fn poll(dir: &Path, scope: &str, pack: &Pack, pause: bool) -> Result<u64> {
    check_scope(scope)?;
    ensure!(dir.ends_with(scope), "scope mismatch");
    let d = Device::new(dir, pack)?;
    let mounted = d.mounted()?;
    let local = mounted && !super::lazy();
    if local {
        d.require_local()?;
    }
    if local || d.local.try_exists()? {
        return Ok(if d.verified(&d.local, false)?.is_some() {
            pack.bytes
        } else {
            pack.bytes - 4096
        });
    }
    if !mounted {
        return Ok(0);
    }
    let status = run("dmsetup", &["status", &d.clone])?;
    let fields: Vec<_> = status.split_whitespace().collect();
    let linear = fields.get(2) == Some(&"linear");
    if !linear {
        let bytes = progress(&fields, pack.bytes)?;
        if bytes < pack.bytes {
            d.heal(scope)?;
            if !fields.contains(&"no_hydration") {
                run("dmsetup", &["message", &d.clone, "0", "disable_hydration"])?;
            }
            if !pause && LIMIT.load(Ordering::Relaxed) != 0 {
                d.schedule(bytes)?;
            }
            return Ok(bytes);
        }
    }
    // 最后一个块的进度只有在整包验证和在线切换都完成后才计入，避免提前向其他节点共享。
    let Some(verified) = d.verified(&d.data(), false)? else {
        return Ok(pack.bytes - 4096);
    };
    d.promote(linear, &verified)?;
    tracing::debug!(
        pack_bytes = pack.bytes,
        hydration_bytes = hydration_bytes(),
        "镜像包已切换本地盘"
    );
    Ok(pack.bytes)
}
fn progress(fields: &[&str], size: u64) -> Result<u64> {
    ensure!(
        fields.len() >= 8
            && fields[2] == "clone"
            && fields.last() == Some(&"rw")
            && fields[5] == "8",
        "invalid clone status"
    );
    let (done, total) = fields[6]
        .split_once('/')
        .context("missing hydration count")?;
    let done = done.parse::<u64>()?;
    ensure!(
        total.parse::<u64>()? == size / 4096 && done <= size / 4096,
        "invalid hydration count"
    );
    Ok(done * 4096)
}
// 新内核在校验状态后追加 FEC 修复计数，未启用 FEC 时显示 "-"。
// 只接受覆盖整个内容包的单段 verity 映射，不能把尾部计数当成校验结果。
fn verity_valid(status: &str, bytes: u64) -> bool {
    let mut fields = status.split_whitespace();
    fields.next() == Some("0")
        && fields.next().and_then(|n| n.parse::<u64>().ok()) == Some(bytes / 512)
        && fields.next() == Some("verity")
        && fields.next() == Some("V")
        && fields
            .next()
            .is_none_or(|n| n == "-" || n.parse::<u64>().is_ok())
        && fields.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publisher_ignores_unmounted_object_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pack = Pack {
            id: "1".repeat(64),
            bytes: 8192,
            verity: "2".repeat(64),
            root: "3".repeat(64),
        };
        let target = dir.path().join("mounts").join(&pack.id);
        fs::create_dir_all(&target)?;
        fs::write(target.join("a".repeat(64)), b"fake")?;
        assert!(mounted_objects(dir.path(), &pack)?.is_none());
        Ok(())
    }

    #[test]
    fn complete_clone_becomes_an_offline_pack_without_a_second_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bytes = [4u8; 8192];
        let p = Pack {
            id: hex::encode(Sha256::digest(bytes)),
            bytes: bytes.len() as u64,
            verity: "a".repeat(64),
            root: "b".repeat(64),
        };
        let d = Device::new(dir.path(), &p)?;
        fs::write(d.data(), bytes)?;
        fs::write(d.bitmap(), [1])?;
        fs::write(d.work.join("cursor"), "4096")?;
        let inode = d.data().metadata()?.ino();
        d.materialize("public")?;
        assert_eq!(d.local.metadata()?.ino(), inode);
        assert!(!d.data().exists() && !d.bitmap().exists() && !d.work.join("cursor").exists());
        assert!(d.verified(&d.local, false)?.is_some());
        d.materialize("public")?;
        assert_eq!(d.local.metadata()?.ino(), inode);
        d.require_local()?;
        fs::write(d.work.join("invalid"), "1")?;
        assert!(d.require_local().is_err());
        Ok(())
    }

    #[test]
    fn reject_corrupt_or_redirected_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bytes = [7u8; 4096];
        let p = Pack {
            id: hex::encode(Sha256::digest(bytes)),
            bytes: 4096,
            verity: "a".repeat(64),
            root: "b".repeat(64),
        };
        let d = Device::new(dir.path(), &p)?;
        fs::write(&d.local, bytes)?;
        assert!(d.verified(&d.local, false)?.is_none());
        drop(d);
        wait_for(|| {
            dir.path()
                .join("devices")
                .join(&p.id)
                .join("verified")
                .exists()
        })?;
        let d = Device::new(dir.path(), &p)?;
        assert!(d.verified(&d.local, false)?.is_some());
        let replacement = d.work.join("replacement");
        fs::write(&replacement, [9u8; 4096])?;
        fs::rename(replacement, &d.local)?;
        assert!(d.verified(&d.local, false)?.is_none());
        drop(d);
        wait_for(|| {
            fs::read_to_string(dir.path().join("devices").join(&p.id).join("verified"))
                .is_ok_and(|m| m.starts_with("bad:"))
        })?;
        let d = Device::new(dir.path(), &p)?;
        assert!(d.verified(&d.local, false).is_err());
        std::os::unix::fs::symlink(&d.local, d.data())?;
        drop(d);
        assert!(Device::new(dir.path(), &p).is_err());
        Ok(())
    }
    #[test]
    fn promotion_stamp_survives_link_but_not_mutation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bytes = [1u8; 4096];
        let p = Pack {
            id: hex::encode(Sha256::digest(bytes)),
            bytes: 4096,
            verity: "a".repeat(64),
            root: "b".repeat(64),
        };
        let d = Device::new(dir.path(), &p)?;
        fs::write(d.data(), bytes)?;
        let prior = d.data().metadata()?;
        fs::write(d.work.join("verified"), stamp(&prior))?;
        fs::hard_link(d.data(), &d.local)?;
        d.refresh_link(&prior)?;
        assert!(d.verified(&d.local, false)?.is_some());
        let changed = [3u8; 4096];
        std::thread::sleep(Duration::from_millis(5));
        fs::write(&d.local, changed)?;
        assert!(d.verified(&d.local, false)?.is_none());
        Ok(())
    }
    #[test]
    fn stale_hash_cannot_publish_after_gc_or_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let work = dir.path().to_path_buf();
        let path = work.join("data");
        File::create(work.join("lock"))?;
        let bytes = [7u8; 4096];
        for gc in [true, false] {
            fs::write(&path, bytes)?;
            let lease = File::create(work.join("verify.lock"))?;
            let file = File::open(&path)?;
            let job = VerifyJob {
                work: work.clone(),
                path: path.clone(),
                before: stamp(&file.metadata()?),
                file,
                digest: hex::encode(Sha256::digest(bytes)),
                lease,
            };
            let replace = if gc {
                work.join("verify.lock")
            } else {
                path.clone()
            };
            fs::remove_file(&replace)?;
            fs::write(replace, [0u8; 4096])?;
            job.run()?;
            assert!(!work.join("verified").exists());
        }
        Ok(())
    }

    #[test]
    fn paced_copy_resumes_and_rejects_recycled_job() -> Result<()> {
        assert_eq!(rate(1000, 30), 37_500_000);
        assert_eq!(rate(10, 0), 0);
        let dir = tempfile::tempdir()?;
        let work = dir.path().to_owned();
        let source = work.join("source");
        let clone = work.join("clone");
        fs::write(&source, [1u8; 8192])?;
        fs::write(&clone, [0u8; 8192])?;
        for name in ["lock", "bitmap"] {
            File::create(work.join(name))?;
        }
        let lease = File::create(work.join("copy.lock"))?;
        let mut job = CopyJob {
            work,
            source,
            clone,
            end: 8192,
            offset: 4096,
            lease,
        };
        assert!(!job.step(4096)?);
        let bytes = fs::read(&job.clone)?;
        assert_eq!(bytes[..4096], [0u8; 4096]);
        assert_eq!(bytes[4096..], [1u8; 4096]);
        assert_eq!(fs::read_to_string(job.work.join("cursor"))?, "8192");
        fs::remove_file(job.work.join("copy.lock"))?;
        File::create(job.work.join("copy.lock"))?;
        job.offset = 0;
        assert!(!job.step(4096)?);
        assert_eq!(fs::read(&job.clone)?, bytes);
        Ok(())
    }
    #[test]
    fn interrupted_window_keeps_cursor_and_retries_in_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let work = dir.path().to_owned();
        let source = work.join("source");
        let clone = work.join("clone");
        let data: Vec<_> = (0..WINDOW + 4096).map(|n| (n / 4096 % 251) as u8).collect();
        fs::write(&source, &data[..WINDOW - 4096])?;
        fs::write(&clone, vec![0u8; data.len()])?;
        for name in ["lock", "bitmap"] {
            File::create(work.join(name))?;
        }
        let lease = File::create(work.join("copy.lock"))?;
        let mut job = CopyJob {
            work,
            source,
            clone,
            end: data.len() as u64,
            offset: 0,
            lease,
        };
        assert!(job.step(WINDOW).is_err());
        assert_eq!(job.offset, 0);
        assert!(!job.work.join("cursor").exists());
        assert!(fs::read(&job.clone)?.iter().all(|&b| b == 0));
        fs::write(&job.source, &data)?;
        assert!(job.step(WINDOW)?);
        assert_eq!(job.offset, WINDOW as u64);
        assert!(!job.step(4096)?);
        assert_eq!(fs::read(&job.clone)?, data);
        assert_eq!(
            fs::read_to_string(job.work.join("cursor"))?,
            job.end.to_string()
        );
        Ok(())
    }

    #[test]
    fn verity_status_with_and_without_fec_statistics() {
        for status in ["0 16 verity V", "0 16 verity V -", "0 16 verity V 3"] {
            assert!(verity_valid(status, 8192), "{status}");
        }
        for status in [
            "0 16 verity C",
            "0 16 verity C -",
            "0 16 verity C 0",
            "0 16 verity V ?",
            "0 16 linear V",
            "0 8 verity V",
            "0 16 verity V\n0 16 verity C",
            "0 16 verity",
        ] {
            assert!(!verity_valid(status, 8192), "{status}");
        }
    }

    #[test]
    fn clone_status() {
        for (status, result) in [
            (
                "0 16 clone 8 2/4096 8 1/2 1 0 4 hydration_threshold 64 hydration_batch_size 32 rw",
                Some(4096),
            ),
            ("0 16 clone 8 2/4096 8 2/2 0 0 0 rw", Some(8192)),
            ("0 16 clone 8 2/4096 8 2/2 0 0 0 ro", None),
            ("0 16 clone 8 2/4096 8 3/2 0 0 0 rw", None),
            ("0 16 clone Fail", None),
        ] {
            assert_eq!(
                progress(&status.split_whitespace().collect::<Vec<_>>(), 8192).ok(),
                result
            );
        }
    }
}
