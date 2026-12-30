//! 镜像分发只处理不可变模板。上游以工作区授权，不能把摘要当成下载权限。
mod build;
mod cache;
pub(crate) use cache::{cached_images, launch, record_hot};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
static PREFETCH: AtomicBool = AtomicBool::new(false);
static COMMANDS: AtomicUsize = AtomicUsize::new(0);
static STARTS: AtomicUsize = AtomicUsize::new(0);

// 直接跟随真实请求生命周期，不依赖三秒一次的压力采样。取消、超时也归还权重。
pub(crate) struct Foreground(&'static AtomicUsize);
impl Drop for Foreground {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
pub(crate) fn foreground(op: &str) -> Option<Foreground> {
    let pending = match op {
        "start" => &STARTS,
        "call" | "connect" | "browser" | "pause" | "snapshot" => &COMMANDS,
        _ => return None,
    };
    pending.fetch_add(1, Ordering::Relaxed);
    Some(Foreground(pending))
}

fn background_divisor() -> u64 {
    if COMMANDS.load(Ordering::Relaxed) > 0 {
        4
    } else if STARTS.load(Ordering::Relaxed) > 0 {
        2
    } else {
        1
    }
}
pub(crate) fn prefetch_allowed() -> bool {
    PREFETCH.load(Ordering::Relaxed) && COMMANDS.load(Ordering::Relaxed) == 0
}
pub(crate) fn defer_replication() -> bool {
    !prefetch_allowed() || STARTS.load(Ordering::Relaxed) > 0
}
pub(crate) mod control;
mod devices;
mod policy;
mod transport;
mod trust;

use crate::{
    artifact,
    model::digest,
    store::{Store, home},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub id: String,
    pub bytes: u64,
    pub verity: String,
    pub root: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub scope: String,
    pub image: String,
    pub metadata: String,
    pub packs: Vec<Pack>,
    pub logical_bytes: u64,
    pub files: u64,
}

pub(crate) fn scope(team: &str) -> String {
    digest(team)
}

pub(crate) fn check_digest(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid distribution digest"
    );
    Ok(())
}
pub(crate) fn check_scope(id: &str) -> Result<()> {
    if id != "public" {
        check_digest(id)?;
    }
    Ok(())
}

pub(crate) fn publisher() -> bool {
    trust::publisher()
}
// 节点数和 P2P 都不决定读盘策略。与安装脚本一致，空配置也使用按需模式。
fn mode() -> std::ffi::OsString {
    env::var_os("OPENSANDBOX_DISTRIBUTION_MODE")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "lazy".into())
}
fn lazy() -> bool {
    mode() == "lazy"
}
fn base() -> PathBuf {
    env::var_os("OPENSANDBOX_DISTRIBUTION_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::store::state_root().join("distribution"))
}
fn scoped(scope: &str) -> Result<PathBuf> {
    check_scope(scope)?;
    let root = base();
    ensure!(
        root.is_absolute() && !root.to_string_lossy().contains([',', ':', '\\', '\n']),
        "invalid distribution cache path"
    );
    for d in [
        &root,
        &root.join("scoped"),
        &root.join("scoped").join(scope),
    ] {
        fs::create_dir_all(d)?;
        let m = d.symlink_metadata()?;
        ensure!(
            m.is_dir()
                && m.uid() == unsafe { libc::geteuid() }
                && m.permissions().mode() & 0o022 == 0,
            "unsafe distribution cache"
        );
    }
    Ok(root.join("scoped").join(scope))
}

fn guard(dir: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(dir.join("locks"))?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("locks").join(name))?;
    f.lock()?;
    Ok(f)
}

// 按需模式须能读取未缓存的内容包，避免只在第一次缺页时才发现宿主能力不足。
fn check_host() -> Result<()> {
    let mode = mode();
    ensure!(
        mode == "local" || mode == "lazy",
        "OPENSANDBOX_DISTRIBUTION_MODE 必须为 local 或 lazy"
    );
    ensure!(
        cfg!(target_os = "linux") && Path::new("/dev/mapper/control").exists(),
        "Worker 需要 Linux device-mapper"
    );
    let paths = env::var_os("PATH").unwrap_or_default();
    let tool = |name: &str| env::split_paths(&paths).any(|p| p.join(name).is_file());
    for name in ["dmsetup", "mount", "losetup", "veritysetup"] {
        ensure!(tool(name), "缺少镜像挂载工具 {name}");
    }
    for name in ["dm_verity", "erofs", "overlay"] {
        ensure!(
            Path::new("/sys/module").join(name).exists(),
            "缺少镜像内核模块 {name}"
        );
    }
    if mode == "lazy" {
        ensure!(
            Path::new("/dev/nbd0").exists()
                && Path::new("/sys/module/dm_clone").exists()
                && tool("nbd-client")
                && tool("nbdkit"),
            "按需加载需要 NBD、nbdkit 和 dm-clone"
        );
    }
    Ok(())
}

pub(crate) fn publish(scope: &str, image: &str, rootfs: &Path) -> Result<()> {
    ensure!(publisher(), "未授权的镜像发布节点");
    check_digest(image)?;
    let dir = scoped(scope)?;
    let _cache = cache::lease()?;
    let _writer = guard(&dir, "publish")?;
    let _image = guard(&dir, image)?;
    let manifest = trust::local(&dir, scope, image)?;
    let manifest = match manifest {
        Some(m)
            if m.packs
                .iter()
                .all(|p| dir.join(format!("packs/{}.erofs", p.id)).is_file()) =>
        {
            m
        }
        _ => build::build(&dir, scope, image, rootfs)?,
    };
    trust::publish(&dir, &manifest)?;
    tracing::info!(%image, packs=manifest.packs.len(),bytes=manifest.logical_bytes,"发布已签名镜像");
    Ok(())
}

// 迁移到空桶时只允许使用已验签且在本机完整的对象，禁止将部分补全文件作为源。
pub(crate) fn republish(scope: &str, image: &str) -> Result<()> {
    check_digest(image)?;
    let dir = scoped(scope)?;
    let _cache = cache::lease()?;
    let _writer = guard(&dir, "publish")?;
    let _image = guard(&dir, image)?;
    let manifest = trust::local(&dir, scope, image)?.context("缺少签名清单")?;
    trust::verify_packs(&dir, &manifest)?;
    trust::publish(&dir, &manifest)
}

fn mounted(root: &Path) -> Result<bool> {
    if !root.try_exists()? {
        return Ok(false);
    }
    let meta = root.symlink_metadata()?;
    ensure!(meta.is_dir(), "unexpected image root");
    Ok(meta.dev()
        != root
            .parent()
            .context("missing mount parent")?
            .metadata()?
            .dev())
}

pub(crate) fn prepare(scope: &str, image: &str) -> Result<Option<PathBuf>> {
    check_digest(image)?;
    let dir = scoped(scope)?;
    let _cache = cache::lease()?;
    let _image = guard(&dir, image)?;
    let start = Instant::now();
    let root = dir.join("roots").join(image);
    // 只有已验签、由本服务持有的挂载可复用。跨重启先恢复分片注册再接收请求。
    let cold = !mounted(&root)?;
    let Some(manifest) = trust::load(&dir, scope, image, !cold)? else {
        return Ok(None);
    };
    if cold {
        // NBD 编号分配有独立锁，后续不同包的设备建立和首次读取可重叠。
        for chunk in manifest.packs.chunks(4) {
            std::thread::scope(|threads| -> Result<()> {
                let jobs = chunk
                    .iter()
                    .map(|p| {
                        std::thread::Builder::new()
                            .spawn_scoped(threads, || devices::mount(&dir, scope, p))
                    })
                    .collect::<std::io::Result<Vec<_>>>()?;
                for job in jobs {
                    job.join()
                        .map_err(|_| anyhow::anyhow!("内容包挂载异常"))??;
                }
                Ok(())
            })?;
        }
        build::mount(&dir, &manifest, &root)?;
    }
    cache::record(scope, image, cold, start.elapsed());
    Ok(Some(root))
}

pub(crate) fn public_root(image: &str) -> Result<PathBuf> {
    prepare("public", image)?.context("缺少已签名的内置镜像")
}

pub(crate) fn is_mounted(scope: &str, image: &str) -> Result<bool> {
    check_scope(scope)?;
    check_digest(image)?;
    mounted(&base().join("scoped").join(scope).join("roots").join(image))
}

// 心跳只查看已经挂载的工具链，不能因能力探测触发下载。
pub(crate) fn mounted_public_root(image: &str) -> Result<PathBuf> {
    ensure!(is_mounted("public", image)?, "内置镜像尚未挂载");
    Ok(base().join("scoped/public/roots").join(image))
}

pub(crate) fn runtime(team: &str, image: &str) -> Result<PathBuf> {
    let private = scope(team);
    check_digest(image)?;
    // 离线时先复用持久化清单。公共镜像只能由受信发布机显式标为 public。
    for domain in [private.as_str(), "public"] {
        if base()
            .join(format!("scoped/{domain}/manifests/{image}.json"))
            .exists()
        {
            return prepare(domain, image)?.context("本地镜像签名丢失");
        }
    }
    if let Some(p) = prepare(&private, image)? {
        return Ok(p);
    }
    prepare("public", image)?.context("缺少已签名的模板，请由发布机迁移原镜像")
}

pub(crate) fn mounted_size(image: &str) -> Result<Option<u64>> {
    check_digest(image)?;
    let dir = scoped("public")?;
    if !mounted(&dir.join("roots").join(image))? {
        return Ok(None);
    }
    Ok(trust::local(&dir, "public", image)?.map(|m| m.logical_bytes))
}

// 首次启动就要能通过本地 NBD 读取基础镜像。此时尚未取得节点租约，仅允许回源。
pub(crate) async fn start_io(st: &Store) -> Result<()> {
    check_host()?;
    scoped("public")?;
    trust::verifier()?;
    transport::start(st.clone()).await?;
    tokio::task::spawn_blocking(cache::recover).await??;
    Ok(())
}
pub(crate) async fn start(st: &Store) -> Result<()> {
    let st = st.clone();
    tokio::spawn(async move {
        // 下载、全量校验和 GC 独立于 Worker 租约心跳，上一轮未结束前不重入。
        loop {
            if let Err(err) = control::tick(&st).await {
                tracing::warn!(error=%err,"分发巡检未完成");
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    });
    Ok(())
}

async fn maintenance(st: &Store, policy: &Value, commands: &[Value]) -> Result<Value> {
    transport::configure(policy).await?;
    let paused = policy["paused"] == true;
    PREFETCH.store(!paused, Ordering::Relaxed);
    devices::set_limit(if paused {
        0
    } else {
        policy["backgroundPercent"].as_u64().unwrap_or(30)
    });
    let pressure = policy["reasons"]
        .as_array()
        .is_some_and(|rs| rs.iter().any(|r| r == "disk"));
    let commands = commands.to_owned();
    let mut pinned = std::collections::HashSet::new();
    let epoch = cache::epoch();
    if pressure || commands.iter().any(|c| c["action"] == "clean") {
        if pressure {
            // 即使暂时没有实例，清除默认镜像也会使 Worker 退出调度。
            let cache = home().join(".cache");
            if let Ok(id) = fs::read_to_string(cache.join("image")) {
                pinned.insert(("public".into(), id.trim().into()));
                if let Ok(d) = fs::read_to_string(cache.join("desktop").join(id.trim())) {
                    pinned.insert(("public".into(), d.trim().into()));
                }
            }
        }
        // 恢复与启动期间的预留也算引用，防止清理正在准备的模板。
        let sessions: Vec<Value> =
            sqlx::query_scalar("SELECT doc FROM sessions WHERE node=$1 AND state<>'deleted'")
                .bind(&st.node)
                .fetch_all(&st.db)
                .await?;
        for doc in sessions {
            let s: crate::model::Session = serde_json::from_value(doc)?;
            pinned.insert((scope(&s.team), s.cfg.image.clone()));
            pinned.insert(("public".to_owned(), s.cfg.image));
            if let Some(a) = s.cfg.artifact {
                pinned.insert(a.distribution_key(&s.team));
            }
        }
    }
    tokio::task::spawn_blocking(move || {
        cache::maintain(&commands, paused, pressure, &pinned, epoch)
    })
    .await?
}

pub(crate) fn verify(scope: &str, image: &str) -> Result<Option<Manifest>> {
    check_digest(image)?;
    let dir = scoped(scope)?;
    let _guard = cache::lease()?;
    trust::load(&dir, scope, image, false)
}

pub(crate) fn verify_packs(scope: &str, image: &str) -> Result<Manifest> {
    check_digest(image)?;
    let dir = scoped(scope)?;
    let _guard = cache::lease()?;
    let manifest = trust::local(&dir, scope, image)?.context("缺少签名清单")?;
    trust::verify_packs(&dir, &manifest)?;
    Ok(manifest)
}

pub(crate) async fn command(args: &[String]) -> Result<()> {
    use crate::builds::image as inputs;
    let output = match args {
        [op, domain, image] if op == "publish" || op == "migrate" => {
            check_scope(domain)?;
            check_digest(image)?;
            ensure!(publisher(), "未授权的镜像发布节点");
            if op == "migrate" {
                inputs::migrate(domain, image)?;
            } else {
                inputs::publish_layout(&home().join(".cache/oci").join(image), domain, image)?;
            }
            serde_json::to_value(verify(domain, image)?.context("未找到已发布的清单")?)?
        }
        [op, domain, image] if op == "mount" => {
            ensure!(
                !lazy(),
                "按需挂载由 Worker 管理。独立挂载请设置 OPENSANDBOX_DISTRIBUTION_MODE=local"
            );
            check_host()?;
            let root = if domain == "public" && inputs::builtin(image)? {
                inputs::bootstrap_image(image)?
            } else {
                prepare(domain, image)?.context("缺少已签名的模板")?
            };
            println!("{}", root.display());
            return Ok(());
        }
        [op, domain, image] if op == "verify" => {
            serde_json::to_value(verify(domain, image)?.context("缺少签名清单")?)?
        }
        [op, domain, image] if op == "verify-packs" => {
            serde_json::to_value(verify_packs(domain, image)?)?
        }
        #[cfg(debug_assertions)]
        [op] if op == "unmount-test" => return cache::unmount_test(),
        [op] if op == "status" => {
            scoped("public")?;
            cache::inspect()?
        }
        _ => anyhow::bail!(
            "distribution publish|migrate|verify|verify-packs|mount <scope> <digest> | status"
        ),
    };
    println!("{output}");
    Ok(())
}
