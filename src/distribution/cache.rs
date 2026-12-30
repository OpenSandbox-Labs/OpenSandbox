//! 生命周期按工作区、镜像和内容包去重。清理前再次扫描引用，禁止强制卸载。
use super::*;
use std::{
    collections::{HashMap, HashSet},
    process::Command,
    sync::{LazyLock, Mutex},
    time::Duration,
};

type Id = (String, String);
type Pins = HashSet<Id>;
static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) fn epoch() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}
#[derive(Clone, Default)]
struct Timing {
    mount: Option<u64>,
    cold: Option<u64>,
    warm: Option<u64>,
    hot: u64,
}
static TIMES: LazyLock<Mutex<HashMap<Id, Timing>>> = LazyLock::new(Default::default);
// 子进程可独立发布镜像。巡检刷新本地完整副本，不能把未挂载的包算作热启动。
static COMPLETE: LazyLock<Mutex<Pins>> = LazyLock::new(Default::default);
pub(super) fn record(scope: &str, image: &str, cold: bool, elapsed: Duration) {
    // 从数据库读取引用到取得 GC 排他锁之间如有新使用者，需要按新快照重试。
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let mut times = TIMES.lock().unwrap();
    let t = times
        .entry((scope.to_owned(), image.to_owned()))
        .or_default();
    if cold {
        t.mount = Some(elapsed.as_millis() as u64);
    }
}

pub(crate) fn cached_images() -> Vec<(String, String)> {
    let mounted = TIMES.lock().unwrap();
    let complete = COMPLETE.lock().unwrap();
    mounted
        .keys()
        .chain(complete.iter().filter(|id| !mounted.contains_key(*id)))
        .cloned()
        .collect()
}

pub(crate) fn record_hot(scope: &str, image: &str, bytes: u64) {
    if let Some(t) = TIMES
        .lock()
        .unwrap()
        .get_mut(&(scope.to_owned(), image.to_owned()))
    {
        t.hot = bytes;
    }
}

pub(crate) fn launch(team: &str, image: &str) -> impl FnOnce(i32) + use<> {
    let ids = [
        (scope(team), image.to_owned()),
        ("public".to_owned(), image.to_owned()),
    ];
    let cold = !ids.iter().any(|id| TIMES.lock().unwrap().contains_key(id));
    move |ms| {
        let mut times = TIMES.lock().unwrap();
        for id in &ids {
            if let Some(t) = times.get_mut(id) {
                if cold {
                    t.cold = Some(ms as u64);
                } else {
                    t.warm = Some(ms as u64);
                }
                break;
            }
        }
    }
}
fn cache_lock() -> Result<File> {
    Ok(File::options()
        .create(true)
        .append(true)
        .read(true)
        .open(base().join("gc.lock"))?)
}
pub(super) fn lease() -> Result<File> {
    let lock = cache_lock()?;
    lock.lock_shared()?;
    Ok(lock)
}

fn inventory() -> Result<Vec<Manifest>> {
    let mut all = vec![];
    for entry in fs::read_dir(base().join("scoped"))? {
        let entry = entry?;
        ensure!(entry.file_type()?.is_dir(), "unsafe scope");
        let scope = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid scope"))?;
        let dir = scoped(&scope)?;
        let indices = dir.join("manifests");
        if !indices.try_exists()? {
            continue;
        }
        for file in fs::read_dir(indices)? {
            let name = file?.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && let Some(m) = trust::local(&dir, &scope, id)?
            {
                all.push(m);
            }
        }
    }
    Ok(all)
}
// 隔离的 NBD 验收进程退出后，按原签名清单回收设备，不操作挂载目录以外的数据。
#[cfg(debug_assertions)]
pub(super) fn unmount_test() -> Result<()> {
    let root = home();
    let state = root.join(".state");
    let ns = crate::store::scope();
    let suffix = ns
        .strip_prefix("opensandbox_test_")
        .context("需要独立验收空间")?;
    ensure!(
        suffix.len() == 12
            && suffix.bytes().all(|b| b.is_ascii_hexdigit())
            && env::var("OPENSANDBOX_REMOTE_WORKER").as_deref() == Ok("1")
            && root.parent().is_some_and(|p| p.ends_with(".cache"))
            && root
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes().starts_with(b"lazy-worker-"))
            && crate::store::state_root() == state
            && base() == state.join("distribution")
            && base().canonicalize()? == base(),
        "仅允许隔离的验收 Worker"
    );
    let lock = cache_lock()?;
    lock.try_lock()?;
    let mut nodes = Vec::new();
    for node in fs::read_dir(crate::store::run_root().join("worker"))? {
        let file = File::open(node?.path().join("node.lock"))?;
        file.try_lock().context("请先停止验收 Worker")?;
        nodes.push(file);
    }
    let manifests = inventory()?;
    for m in &manifests {
        let root = scoped(&m.scope)?.join("roots").join(&m.image);
        if mounted(&root)? {
            ensure!(
                Command::new("umount").arg(root).status()?.success(),
                "镜像仍被引用"
            );
        }
    }
    let mut seen = HashSet::new();
    for m in &manifests {
        let dir = scoped(&m.scope)?;
        for p in &m.packs {
            if seen.insert((&m.scope, &p.id)) {
                devices::unmount(&dir, p)?;
            }
        }
    }
    Ok(())
}

pub(super) fn recover() -> Result<()> {
    let _guard = lease()?;
    let lazy = super::lazy();
    for m in inventory()? {
        let dir = scoped(&m.scope)?;
        if lazy {
            for p in &m.packs {
                transport::source(&m.scope, p)?;
            }
        }
        // 切回本地模式后不再启动旧位图对应的 NBD 源，等首次挂载按整包接管。
        if mounted(&dir.join("roots").join(&m.image))? {
            record(&m.scope, &m.image, false, Duration::ZERO);
        } else if lazy
            && m.packs
                .iter()
                .any(|p| dir.join(format!("devices/{}/bitmap", p.id)).is_file())
        {
            prepare(&m.scope, &m.image)?;
        }
    }
    Ok(())
}

fn clean(scope: &str, image: &str, pinned: &Pins, pressure: bool, snapshot: u64) -> Result<()> {
    // 没有系统桶时，本地清单和内容包可能是唯一副本。自动回收跳过，手动清理明确拒绝。
    if !artifact::enabled() {
        ensure!(pressure, "未配置镜像源站，不能清理唯一的本地副本");
        return Ok(());
    }
    let read = lease()?;
    let mut all = inventory()?;
    let mut unused = vec![];
    let mut kept = HashSet::new();
    let mut other_meta = HashSet::new();
    if !image.is_empty() {
        check_digest(image)?;
        check_scope(scope)?;
        ensure!(
            !pinned.contains(&(scope.to_owned(), image.to_owned())),
            "模板仍在使用"
        );
    }
    // 自动回收每轮只释放一个最早使用的模板，并给新预热和启动留出缓冲。
    all.sort_by_key(|m| {
        base()
            .join(format!("scoped/{}/manifests/{}.json", m.scope, m.image))
            .metadata()
            .and_then(|m| m.modified())
            .ok()
    });
    for m in &all {
        let id = (m.scope.clone(), m.image.clone());
        let requested = image.is_empty() || (m.image == image && m.scope == scope);
        let fresh = pressure
            && (!unused.is_empty()
                || scoped(&m.scope)?
                    .join(format!("manifests/{}.json", m.image))
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .unwrap_or_default()
                    < Duration::from_secs(120));
        if requested && !pinned.contains(&id) && !fresh {
            unused.push(m);
        } else {
            kept.extend(m.packs.iter().map(|p| (m.scope.clone(), p.id.clone())));
            other_meta.insert((m.scope.clone(), m.metadata.clone()));
        }
    }
    drop(read);
    if unused.is_empty() {
        return Ok(());
    }
    // 本地签发的镜像可能尚未上传到当前桶。回源时不持排他锁，避免阻塞前台挂载。
    for m in &unused {
        let rel = format!("manifests/{}.json", m.image);
        let key = format!("distribution/v2/{}/{rel}", m.scope);
        ensure!(
            artifact::signed_index(&key)?.context("源站缺少签名清单")?
                == fs::read(scoped(&m.scope)?.join(rel))?,
            "源站签名清单不匹配，保留本地副本"
        );
    }
    let lock = cache_lock()?;
    lock.try_lock().context("分发缓存正在使用")?;
    // 其他发布进程也可能在回源期间增加共享包引用，不能只检查本进程的 epoch。
    let current = inventory()?;
    let by_id = |m: &Manifest| (m.scope.clone(), m.image.clone());
    let expected: HashMap<_, _> = all.iter().map(|m| (by_id(m), m)).collect();
    ensure!(
        snapshot == epoch()
            && current.len() == all.len()
            && current.iter().all(|m| expected.get(&by_id(m)) == Some(&m)),
        "镜像引用发生变化，请重试"
    );
    for m in &unused {
        let root = scoped(&m.scope)?.join("roots").join(&m.image);
        if mounted(&root)? {
            ensure!(
                Command::new("umount").arg(&root).status()?.success(),
                "镜像仍被引用"
            );
        }
    }
    for m in unused {
        let dir = scoped(&m.scope)?;
        for p in &m.packs {
            if !kept.insert((m.scope.clone(), p.id.clone())) {
                continue;
            }
            devices::unmount(&dir, p)?;
            transport::forget(&m.scope, p)?;
            remove(&dir.join(format!("packs/{}.erofs", p.id)))?;
            remove(&dir.join(format!("verity/{}.verity", p.verity)))?;
            let work = dir.join("devices").join(&p.id);
            if work.try_exists()? {
                fs::remove_dir_all(work)?;
            }
        }
        if !other_meta.contains(&(m.scope.clone(), m.metadata.clone())) {
            remove(&dir.join(format!("metadata/{}.cfs", m.metadata)))?;
        }
        remove(&dir.join(format!("manifests/{}.json", m.image)))?;
        let id = (m.scope.clone(), m.image.clone());
        TIMES.lock().unwrap().remove(&id);
        COMPLETE.lock().unwrap().remove(&id);
    }
    Ok(())
}
fn remove(file: &Path) -> Result<()> {
    if file.try_exists()? {
        fs::remove_file(file)?
    }
    Ok(())
}
pub(super) fn inspect() -> Result<Value> {
    let _lock = lease()?;
    Ok(serde_json::to_value(inventory()?)?)
}
fn execute(cmd: &Value, pinned: &Pins, snapshot: u64) -> Result<()> {
    let scope = cmd["scope"].as_str().unwrap_or_default();
    let image = cmd["image"].as_str().unwrap_or_default();
    match cmd["action"].as_str() {
        Some("preheat") => {
            prepare(scope, image)?.context("无可信镜像")?;
            Ok(())
        }
        Some("clean") => clean(scope, image, pinned, false, snapshot),
        Some("stop" | "resume") => Ok(()),
        _ => anyhow::bail!("不支持的操作"),
    }
}
pub(super) fn maintain(
    commands: &[Value],
    paused: bool,
    pressure: bool,
    pinned: &Pins,
    snapshot: u64,
) -> Result<Value> {
    let mut errors = json!({});
    for cmd in commands {
        if let Err(e) = execute(cmd, pinned, snapshot) {
            tracing::warn!(error=%e,"镜像操作失败");
            errors[cmd["id"].as_str().unwrap_or_default()] = json!("operation failed");
        }
    }
    if pressure && let Err(e) = clean("", "", pinned, true, snapshot) {
        tracing::warn!(error=%e,"缓存回收稍后重试");
    }
    let _lock = lease()?;
    let mut progress = HashMap::new();
    let mut packs = vec![];
    let mut images = vec![];
    let (mut raw, mut unique, mut allocated) = (0u64, 0u64, 0u64);
    let mut logical = 0;
    let mut physical = 0;
    let mut queue = 0;
    let manifests = inventory()?;
    let mut complete = Pins::new();
    let mut refs = HashMap::new();
    for m in &manifests {
        for p in &m.packs {
            *refs.entry((&m.scope, &p.id)).or_insert(0usize) += 1;
        }
    }
    for m in &manifests {
        let dir = scoped(&m.scope)?;
        let (mut bytes, mut cached, mut shared) = (0, 0, 0);
        for p in &m.packs {
            let key = (&m.scope, &p.id);
            if refs[&key] > 1 {
                shared += p.bytes;
            }
            let n = if let Some(&n) = progress.get(&key) {
                n
            } else {
                // 统计实际分配的磁盘块。提升后的目标文件和 data 为同一 inode，只计算一次。
                unique += p.bytes;
                if let Ok(meta) = dir
                    .join(format!("packs/{}.erofs", p.id))
                    .metadata()
                    .or_else(|_| dir.join(format!("devices/{}/data", p.id)).metadata())
                {
                    allocated += meta.blocks() * 512;
                }
                let n = match devices::poll(&dir, &m.scope, p, paused) {
                    Ok(n) => n,
                    Err(e) => {
                        tracing::warn!(error=%e,pack=%p.id,"内容包巡检失败");
                        errors[&p.id] = json!("pack unavailable");
                        0
                    }
                };
                if n == p.bytes {
                    transport::share(&m.scope, p)?;
                    packs.push(json!({"scope":m.scope,"id":p.id,"bytes":n}));
                } else {
                    queue += 1;
                }
                progress.insert(key, n);
                physical += n;
                n
            };
            raw += p.bytes;
            bytes += p.bytes;
            cached += n;
        }
        let id = (m.scope.clone(), m.image.clone());
        let t = TIMES.lock().unwrap().get(&id).cloned().unwrap_or_default();
        if cached == bytes && trust::complete(&dir, m) {
            complete.insert(id);
        }
        logical += m.logical_bytes;
        images.push(json!({"scope":m.scope,"image":m.image,"bytes":bytes,"packIds":m.packs.iter().map(|p|&p.id).collect::<Vec<_>>(),"logicalBytes":m.logical_bytes,"cachedBytes":cached,"sharedBytes":shared,"addedBytes":bytes-shared,"mountMs":t.mount,"hotBytes":t.hot,"hotCachedBytes":if cached==bytes {t.hot} else {0},"coldMs":t.cold,"warmMs":t.warm}));
    }
    *COMPLETE.lock().unwrap() = complete;
    let mut value = transport::stats();
    value["logicalBytes"] = json!(logical);
    value["rawBytes"] = json!(raw);
    value["uniqueBytes"] = json!(unique);
    value["allocatedBytes"] = json!(allocated);
    value["physicalBytes"] = json!(physical);
    value["hydrationBytes"] = json!(devices::hydration_bytes());
    value["queue"] = json!(queue);
    value["images"] = json!(images);
    value["packs"] = json!(packs);
    value["errors"] = errors;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_images_keep_scopes_distinct_without_counting_mounts_twice() {
        let image = digest("local-cache-scope-test");
        let public = ("public".to_owned(), image.clone());
        let private = (scope("local-cache-team"), image.clone());
        TIMES
            .lock()
            .unwrap()
            .insert(public.clone(), Timing::default());
        COMPLETE
            .lock()
            .unwrap()
            .extend([public.clone(), private.clone()]);
        let mut actual = cached_images();
        TIMES.lock().unwrap().remove(&public);
        COMPLETE.lock().unwrap().retain(|(_, id)| id != &image);
        actual.retain(|(_, id)| id == &image);
        actual.sort_unstable();
        assert_eq!(actual, [private, public]);
    }
}
