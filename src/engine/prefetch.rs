//! 冷启动只投递任务。内核不支持、后台拥塞或缓存失效均不影响实例就绪。
use rustix::fs::{Advice, Mode, OFlags, ResolveFlags, fadvise, inotify, openat2};
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsStr,
    fs::File,
    mem::MaybeUninit,
    num::NonZeroU64,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{Mutex, mpsc},
    time::Duration,
};

const FILES: usize = 64;
const BUDGET: u64 = 8 << 20;
type Profile = Vec<PathBuf>;
static PROFILES: Mutex<VecDeque<(String, Profile)>> = Mutex::new(VecDeque::new());
static ACTIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Slot(String);
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().retain(|d| d != &self.0);
    }
}

#[cfg(test)]
fn start(cache: &Path, digest: &str) -> Option<mpsc::Sender<()>> {
    start_at(cache.join("images").join(digest), digest)
}

pub(super) fn start_at(root: PathBuf, digest: &str) -> Option<mpsc::Sender<()>> {
    if digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        || std::env::var_os("OPENSANDBOX_IMAGE_PREFETCH").is_some_and(|v| v == "0")
    {
        return None;
    }
    // 不同工作区可有同一镜像摘要，不能共享访问历史。
    let profile = if root.parent()?.ends_with("roots") {
        if !crate::distribution::prefetch_allowed() {
            return None;
        }
        format!(
            "{}/{}",
            root.parent()?.parent()?.file_name()?.to_str()?,
            digest
        )
    } else {
        digest.to_owned()
    };
    let digest = profile.as_str();
    // 同摘要实例共享内核页缓存。并发启动时只由首个实例收集或预读，其他实例不等待。
    let slot = {
        let mut active = ACTIVE.lock().unwrap();
        if active.len() >= 4 || active.iter().any(|d| d == digest) {
            return None;
        }
        active.push(digest.to_owned());
        Slot(digest.to_owned())
    };
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("image-prefetch".into())
        .spawn(move || {
            if let Ok(root) = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_PATH | libc::O_NOFOLLOW)
                .open(root)
            {
                run(root, slot.0.clone(), rx);
            }
        })
        .ok()?;
    Some(tx)
}

fn run(root: File, digest: String, done: mpsc::Receiver<()>) {
    let profile = PROFILES
        .lock()
        .unwrap()
        .iter()
        .find(|(key, _)| key == &digest)
        .map(|(_, p)| p.clone());
    if let Some(paths) = profile {
        let bytes = advise(&root, &paths);
        if let Some((scope, image)) = digest.split_once('/') {
            crate::distribution::record_hot(scope, image, bytes);
        }
        tracing::debug!(%digest, bytes, "image prefetch advised");
        return;
    }
    // 同一摘要并发冷启动共享采样结果。失败或超时不发布，命中时不采样自己的预读。
    let Some(watch) = Watch::new(&root) else {
        return;
    };
    if done.recv_timeout(Duration::from_secs(60)).is_err() {
        return;
    }
    let paths = watch.collect();
    if paths.is_empty() {
        return;
    }
    let mut profiles = PROFILES.lock().unwrap();
    if !profiles.iter().any(|(key, _)| key == &digest) {
        tracing::debug!(%digest, files=paths.len(), "image prefetch learned");
        if profiles.len() == 64 {
            profiles.pop_front();
        }
        profiles.push_back((digest, paths));
    }
}

// 镜像根允许是 SquashFS/EROFS 挂载点。根以下拒绝跨挂载、软链接和魔术链接。
// 先用 O_PATH 固定对象，检查类型后只通过内核 fd 重新打开，避免触碰设备或 FIFO。
fn pin(root: &File, path: &Path) -> Option<File> {
    openat2(
        root,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .ok()
    .map(File::from)
}

fn proc_fd(file: &File) -> String {
    format!("/proc/self/fd/{}", file.as_raw_fd())
}

fn advise(root: &File, paths: &[PathBuf]) -> u64 {
    let mut bytes = 0;
    for path in paths.iter().take(FILES) {
        if bytes == BUDGET {
            break;
        }
        let Some(file) = pin(root, path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Some(len) = NonZeroU64::new(meta.len().min(1 << 20).min(BUDGET - bytes)) else {
            continue;
        };
        if let Ok(fd) = File::open(proc_fd(&file))
            && fadvise(fd, 0, Some(len), Advice::WillNeed).is_ok()
        {
            bytes += len.get();
        }
    }
    bytes
}

struct Watch {
    fd: OwnedFd,
    dirs: HashMap<i32, &'static str>,
}

impl Watch {
    fn new(root: &File) -> Option<Self> {
        let fd =
            inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).ok()?;
        let mut dirs = HashMap::new();
        // 不递归遍历懒挂载，只观察引导程序、解释器和共享库常用的目录。
        for dir in [
            ".",
            "bin",
            "usr/bin",
            "usr/local/bin",
            "etc",
            "lib",
            "lib64",
            "usr/lib",
            "lib/x86_64-linux-gnu",
            "lib/aarch64-linux-gnu",
            "usr/lib/x86_64-linux-gnu",
            "usr/lib/aarch64-linux-gnu",
            "usr/lib/python3.12",
            "usr/lib/python3.12/encodings",
            "usr/lib/python3.12/lib-dynload",
            "opt",
            "opt/browser",
            "opt/browser/playwright-core",
            ".opensandbox/bin",
            ".opensandbox/lib",
            ".opensandbox/lib/python3.12",
            "app",
        ] {
            let Some(file) = pin(root, Path::new(dir)) else {
                continue;
            };
            if let Ok(wd) = inotify::add_watch(
                &fd,
                proc_fd(&file),
                inotify::WatchFlags::OPEN | inotify::WatchFlags::ONLYDIR,
            ) {
                dirs.insert(wd, dir);
            }
        }
        Some(Self { fd, dirs })
    }

    fn collect(self) -> Profile {
        let mut buf = [MaybeUninit::uninit(); 8192];
        let mut events = inotify::Reader::new(self.fd, &mut buf);
        let mut paths = Vec::new();
        for _ in 0..2048 {
            let Ok(event) = events.next() else { break };
            if event.events().contains(inotify::ReadFlags::ISDIR) {
                continue;
            }
            if let (Some(dir), Some(name)) = (self.dirs.get(&event.wd()), event.file_name()) {
                let path = Path::new(dir).join(OsStr::from_bytes(name.to_bytes()));
                if !paths.contains(&path) {
                    paths.push(path);
                }
                if paths.len() == FILES {
                    break;
                }
            }
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn bounds_and_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("root");
        fs::create_dir(&dir).unwrap();
        let root = File::open(&dir).unwrap();
        fs::write(tmp.path().join("outside"), "private").unwrap();
        symlink("../outside", dir.join("link")).unwrap();
        symlink("..", dir.join("parent")).unwrap();
        symlink("/proc/self/status", dir.join("magic")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(dir.join("pipe"))
                .status()
                .unwrap()
                .success()
        );
        for path in [
            "../outside",
            "/etc/passwd",
            "link",
            "parent/outside",
            "magic",
            "pipe",
        ] {
            assert_eq!(advise(&root, &[path.into()]), 0);
        }
        let watch = Watch::new(&root).unwrap();
        for i in 0..100 {
            File::create(dir.join(i.to_string()))
                .unwrap()
                .set_len(4 << 20)
                .unwrap();
        }
        let paths = watch.collect();
        assert_eq!(paths.len(), FILES);
        assert_eq!(advise(&root, &paths[..1]), 1 << 20);
        assert_eq!(advise(&root, &paths), BUDGET);
    }

    #[test]
    #[ignore = "tests/image-prefetch.sh 提供只读挂载"]
    fn readonly_mount() {
        let cache = PathBuf::from(std::env::var_os("PREFETCH_TEST_CACHE").unwrap());
        let digest = "a".repeat(64);
        let dir = cache.join("images").join(&digest);
        let root = File::open(&dir).unwrap();
        // 用实际进程打开热点文件，未读取的冷文件不应进入画像。
        let done = start(&cache, &digest).unwrap();
        assert!(start(&cache, &digest).is_none());
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            let out = std::process::Command::new("cat")
                .arg(dir.join("bin/hot"))
                .output()
                .unwrap();
            assert_eq!(out.stdout, b"hello");
        }
        done.send(()).unwrap();
        let wait = || {
            for _ in 0..200 {
                if ACTIVE.lock().unwrap().is_empty() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("后台任务未结束");
        };
        wait();
        let profile = PROFILES.lock().unwrap().front().cloned().unwrap();
        assert_eq!(profile, (digest.clone(), vec![PathBuf::from("bin/hot")]));
        let watch = Watch::new(&root).unwrap();
        let _done = start(&cache, &digest).unwrap();
        wait();
        assert_eq!(watch.collect(), profile.1);
        assert_eq!(advise(&root, &profile.1), 5);
    }
}
