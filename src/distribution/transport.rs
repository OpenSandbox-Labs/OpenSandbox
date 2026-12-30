//! 只接受已注册的清单，不从 URL 拼接任意本地文件名或外部地址。
use super::{Pack, base, check_digest, check_scope, control};
use crate::{model::random, store::Store};
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{ConnectInfo, OriginalUri, State},
    http::{HeaderMap, Method, StatusCode as Status},
    response::Response,
    routing::get,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, Metadata},
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    sync::{OnceCell, Semaphore},
    time::timeout,
};
mod fetch;
mod proof;
mod verify;
pub(super) fn authorize(m: &super::Manifest, signature: &str) -> Result<()> {
    proof::register(m, signature)
}
#[cfg(test)]
mod tests;

const LOCAL: &str = "127.0.0.1:65111";
const PEER: u16 = 65112;
// dfdaemon v1.5 的最小分片是 4 MiB。授权只允许取指定分片及探测首字节。
const PIECE: u64 = 4 << 20;
fn public(path: &str) -> bool {
    path.starts_with("/distribution/v2/public/packs/")
}
struct Grant {
    until: Instant,
    path: String,
    start: u64,
    end: u64,
    piece: Arc<Flight>,
    probe: Flight,
}
impl Grant {
    fn allows(&self, path: &str, start: u64, end: u64) -> bool {
        public(path)
            && path == self.path
            && Instant::now() < self.until
            && ((start, end) == (self.start, self.end) || (start, end) == (0, 0))
    }
}
const MAX: u64 = 32 << 20;
static SERVER: OnceLock<Arc<Server>> = OnceLock::new();

#[derive(Clone)]
struct Entry {
    tree: verify::Tree,
    size: u64,
    verified: Option<Arc<Metadata>>,
}
#[derive(Default)]
struct Counters {
    upload: AtomicU64,
    download: AtomicU64,
    peer: AtomicU64,
    origin: AtomicU64,
    tree_bytes: AtomicU64,
    dragon: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    invalid: AtomicU64,
    window_hits: AtomicU64,
    window_misses: AtomicU64,
    peers: Mutex<HashMap<String, PeerStats>>,
}
#[derive(serde::Serialize, Default)]
struct PeerStats {
    bytes: u64,
    failures: u64,
}
type Window = (String, u64, u64);
type Flight = OnceCell<Option<Bytes>>;
// 慢连接应持有字节额度直到 HTTP 写出完成，避免只限制请求数时同时分配数 GiB。
struct Payload {
    data: Bytes,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl AsRef<[u8]> for Payload {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
struct Server {
    foreground_bytes: Arc<Semaphore>,
    background_bytes: Arc<Semaphore>,
    store: Store,
    auth: Option<String>,
    entries: Mutex<HashMap<String, Entry>>,
    local: Semaphore,
    remote: Semaphore,
    callback: Semaphore,
    flights: Mutex<HashMap<Window, Weak<Flight>>>,
    windows: Mutex<HashMap<Window, (Instant, Bytes)>>,
    policy: Mutex<(Instant, Arc<Value>)>,
    stats: Counters,
    sample: Mutex<(Instant, u64, u64)>,
    ip: Option<Ipv4Addr>,
    direct: reqwest::Client,
    proxy: Option<reqwest::Client>,
    capabilities: Mutex<HashMap<String, Arc<Grant>>>,
    failures: Mutex<HashMap<String, (Instant, u32)>>,
    next_upload: Mutex<Instant>,
    link: u64,
}
impl Server {
    // 控制面失联时停止对外共享。已挂载的前台读取仍可使用原策略允许的回源。
    fn policy(&self) -> Arc<Value> {
        let (at, p) = &*self.policy.lock().unwrap();
        if at.elapsed() > Duration::from_secs(45) {
            return Arc::new(json!({"originFallback":p["originFallback"]}));
        }
        p.clone()
    }
}
pub(super) fn header() -> Result<PathBuf> {
    Ok(base().join("nbd.header"))
}
fn credential() -> Result<String> {
    let path = header()?;
    fs::create_dir_all(base())?;
    if !path.exists() {
        let temp = tempfile::NamedTempFile::new_in(base())?;
        fs::write(
            temp.path(),
            format!("Authorization: Bearer {}\n", random(32)),
        )?;
        temp.persist_noclobber(&path)?;
    }
    let m = fs::symlink_metadata(&path)?;
    ensure!(
        m.is_file() && m.permissions().mode() & 0o077 == 0,
        "NBD 凭证权限错误"
    );
    let raw = fs::read_to_string(path)?;
    let value = raw
        .trim_end()
        .strip_prefix("Authorization: ")
        .context("NBD 凭证无效")?;
    ensure!(value.starts_with("Bearer ") && value.len() >= 39 && !value.contains(['\n', '\r']));
    Ok(value.to_owned())
}
fn key(scope: &str, pack: &Pack) -> Result<String> {
    check_scope(scope)?;
    check_digest(&pack.id)?;
    ensure!(pack.bytes > 0 && pack.bytes.is_multiple_of(4096));
    Ok(format!("/distribution/v2/{scope}/packs/{}.erofs", pack.id))
}
fn file(path: &str) -> PathBuf {
    base()
        .join("scoped")
        .join(path.strip_prefix("/distribution/v2/").unwrap())
}
fn register(scope: &str, pack: &Pack, verified: bool) -> Result<String> {
    let path = key(scope, pack)?;
    let server = SERVER.get().context("Range 服务未启动")?;
    let mut map = server.entries.lock().unwrap();
    check_digest(&pack.root)?;
    check_digest(&pack.verity)?;
    let tree = verify::Tree {
        path: base()
            .join("scoped")
            .join(scope)
            .join(format!("verity/{}.verity", pack.verity)),
        root: hex::decode(&pack.root)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid verity root"))?,
        size: pack.bytes,
    };
    let entry = map.entry(path.clone()).or_insert(Entry {
        tree: tree.clone(),
        size: pack.bytes,
        verified: None,
    });
    ensure!(entry.tree == tree);
    if verified {
        let m = fs::symlink_metadata(file(&path))?;
        ensure!(m.is_file() && m.len() == pack.bytes);
        entry.verified = Some(Arc::new(m));
    }
    Ok(path)
}
pub(super) fn forget(scope: &str, pack: &Pack) -> Result<()> {
    let path = key(scope, pack)?;
    if let Some(server) = SERVER.get() {
        // 最后一个模板释放后不再对外提供数据，也不复用已清除的窗口。
        server.entries.lock().unwrap().remove(&path);
        server
            .windows
            .lock()
            .unwrap()
            .retain(|(p, _, _), _| p != &path);
        server
            .capabilities
            .lock()
            .unwrap()
            .retain(|_, g| g.path != path);
        proof::forget(&path);
    }
    Ok(())
}
pub(super) fn share(scope: &str, pack: &Pack) -> Result<()> {
    register(scope, pack, true).map(drop)
}
pub(super) fn source(scope: &str, pack: &Pack) -> Result<String> {
    Ok(format!(
        "http://{LOCAL}/nbd{}",
        register(scope, pack, false)?
    ))
}
// 本机只管理专用隧道的分发端口。用同一笔 nft 事务续短租约，服务意外退出时由内核停传。
fn upload_rules(policy: &Value, link: u64) -> String {
    let mut rules = String::from(
        "flush set inet osb_distribution sharing; flush chain inet osb_distribution upload_limit",
    );
    if policy["uploads"] == true {
        let percent = policy["uploadPercent"].as_u64().unwrap_or(20).clamp(1, 100);
        let kib = (link * percent / 100 / 1024).max(1);
        // 常态由应用在发送前限速，两种来源同时对外服务时再由隧道统一限制。
        rules.push_str(&format!(r#"; add element inet osb_distribution sharing {{ "wg-osb" }}; add rule inet osb_distribution upload_limit limit rate over {kib} kbytes/second burst 512 kbytes drop"#));
    }
    rules
}

pub(super) async fn configure(policy: &Value) -> Result<()> {
    if let Some(s) = SERVER.get() {
        if s.ip.is_some() {
            let status = tokio::process::Command::new("nft")
                .arg(upload_rules(policy, s.link))
                .status()
                .await?;
            ensure!(
                status.success(),
                "请在 Worker 上重新执行 deploy/distribution.sh peer 装载分发策略"
            );
        }
        *s.policy.lock().unwrap() = (Instant::now(), Arc::new(policy.clone()))
    }
    Ok(())
}
pub(super) fn stats() -> Value {
    let Some(s) = SERVER.get() else {
        return json!({});
    };
    let c = &s.stats;
    let mut last = s.sample.lock().unwrap();
    let elapsed = last.0.elapsed().as_secs_f64().max(0.001);
    let (u, d) = (c.upload.load(Relaxed), c.download.load(Relaxed));
    let bps = |bytes: u64| (bytes as f64 / elapsed) as u64;
    let data = json!({
        "wgIp":s.ip.map(|i|i.to_string()).unwrap_or_default(),
        "uploadsInFlight":64 - s.remote.available_permits(),"uploadBytes":u,"downloadBytes":d,"peerBytes":c.peer.load(Relaxed),
        "originBytes":c.origin.load(Relaxed),"verityBytes":c.tree_bytes.load(Relaxed),"dragonflyBytes":c.dragon.load(Relaxed),
        "hits":c.hits.load(Relaxed),"misses":c.misses.load(Relaxed),
        "windowHits":c.window_hits.load(Relaxed),"windowMisses":c.window_misses.load(Relaxed),
        "invalidBlocks":c.invalid.load(Relaxed),"peerStats":&*c.peers.lock().unwrap(),
        "uploadBps":bps(u-last.1),"downloadBps":bps(d-last.2)
    });
    *last = (Instant::now(), u, d);
    data
}
pub(super) fn require_origin() -> Result<()> {
    ensure!(crate::artifact::enabled(), "缺少内容包且未配置源站");
    if let Some(s) = SERVER.get() {
        ensure!(s.policy()["originFallback"] != false, "已禁止内容包回源");
    }
    Ok(())
}
// 大校验树和完整内容包共用回源预算。只保留有限窗口，按偏移顺序校验整个签名对象。
pub(super) fn fetch_object(
    key: &str,
    path: &std::path::Path,
    sha: &str,
    size: u64,
) -> Result<Metadata> {
    use futures_util::{StreamExt, stream};
    use sha2::{Digest, Sha256};
    use std::io::Write;
    const SLICE: u64 = 2 << 20;
    let pack = key.ends_with(".erofs");
    let dir = path.parent().context("缺少分发目录")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    if pack {
        // 先按签名包长预留磁盘，失败时临时文件自动归还空间。
        rustix::fs::fallocate(tmp.as_file(), rustix::fs::FallocateFlags::empty(), 0, size)?;
    }
    let mut hash = Sha256::new();
    crate::artifact::wait(async {
        let mut reads = stream::iter((0..size).step_by(SLICE as usize))
            .map(|start| async move {
                let end = start.saturating_add(SLICE).min(size) - 1;
                let _lease = if let Some(s) = SERVER.get() {
                    if pack {
                        require_origin()?;
                    }
                    Some(control::origin_lease(&s.store, end - start + 1).await?)
                } else {
                    None
                };
                let req =
                    crate::artifact::read_range(key, start, end)?.timeout(Duration::from_secs(15));
                let bytes = fetch::receive(req, start, end, size).await?;
                if let Some(s) = SERVER.get() {
                    let n = bytes.len() as u64;
                    if pack {
                        s.stats.origin.fetch_add(n, Relaxed);
                        s.stats.download.fetch_add(n, Relaxed);
                    } else {
                        s.stats.tree_bytes.fetch_add(n, Relaxed);
                    }
                }
                Ok::<_, anyhow::Error>(bytes)
            })
            .buffered(6);
        while let Some(result) = reads.next().await {
            let data = result?;
            hash.update(&data);
            tmp.write_all(&data)?;
        }
        Ok(())
    })?;
    ensure!(hex::encode(hash.finalize()) == sha, "分发对象摘要错误");
    tmp.as_file().sync_all()?;
    let meta = tmp.as_file().metadata()?;
    ensure!(meta.len() == size, "分发对象长度错误");
    tmp.persist_noclobber(path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(meta)
}
pub(super) async fn start(store: Store) -> Result<()> {
    // 按需读取只用本机回环端口，是否启用跨节点分发由下方的代理配置独立决定。
    let local = if super::lazy() {
        Some(TcpListener::bind(LOCAL).await?)
    } else {
        None
    };
    let client = || {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
    };
    let mut peer = None;
    let mut proxy = None;
    if let Some(url) = std::env::var("OPENSANDBOX_DRAGONFLY_PROXY")
        .ok()
        .filter(|u| !u.is_empty())
    {
        ensure!(
            url == "http://127.0.0.1:65001",
            "必须使用部署的本机 Dragonfly"
        );
        let out = tokio::process::Command::new("ip")
            .args([
                "-4", "-o", "addr", "show", "dev", "wg-osb", "scope", "global",
            ])
            .output()
            .await?;
        let ip = std::str::from_utf8(&out.stdout)?
            .split_whitespace()
            .nth(3)
            .and_then(|s| s.split('/').next())
            .context("wg-osb 缺失")?
            .parse::<Ipv4Addr>()?;
        ensure!(ip.is_private());
        peer = Some((ip, TcpListener::bind((ip, PEER)).await?));
        proxy = Some(client().proxy(reqwest::Proxy::http(url)?).build()?);
    }
    let now = Instant::now();
    let server = Arc::new(Server {
        store,
        auth: local.is_some().then(credential).transpose()?,
        entries: Mutex::default(),
        foreground_bytes: Arc::new(Semaphore::new(128 << 20)),
        background_bytes: Arc::new(Semaphore::new(128 << 20)),
        local: Semaphore::new(64),
        remote: Semaphore::new(64),
        callback: Semaphore::new(8),
        flights: Mutex::default(),
        windows: Mutex::default(),
        policy: Mutex::new((now, Arc::new(json!({})))),
        stats: Counters::default(),
        sample: Mutex::new((now, 0, 0)),
        ip: peer.as_ref().map(|p| p.0),
        direct: client().build()?,
        proxy,
        capabilities: Mutex::default(),
        failures: Mutex::default(),
        next_upload: Mutex::new(now),
        link: std::env::var("OPENSANDBOX_LINK_MBPS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1000)
            .clamp(1, 1_000_000)
            * 125000,
    });
    ensure!(SERVER.set(server.clone()).is_ok());
    let serve = |listener, remote| {
        let app = Router::new()
            .route("/{*path}", get(handle))
            .with_state((server.clone(), remote));
        tokio::spawn(async move {
            if let Err(e) = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            {
                tracing::error!(%e,"分发监听失败")
            }
        })
    };
    if let Some(local) = local {
        serve(local, false);
    }
    if let Some((_, listener)) = peer {
        serve(listener, true);
    }
    Ok(())
}
fn source_range(headers: &HeaderMap, size: u64, nbd: bool) -> Option<(u64, u64)> {
    if nbd {
        let (start, end) = range(headers, size.checked_add(1)?)?;
        if start < end && start.is_multiple_of(512) && end.is_multiple_of(512) {
            return Some((start, end - 1));
        }
    }
    range(headers, size)
}
fn range(headers: &HeaderMap, size: u64) -> Option<(u64, u64)> {
    let mut all = headers.get_all("range").iter();
    let (a, b) = all
        .next()?
        .to_str()
        .ok()?
        .strip_prefix("bytes=")?
        .split_once('-')?;
    if all.next().is_some() || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        size.checked_sub(1)?
    } else {
        b.parse().ok()?
    };
    (start <= end && end < size && end - start < MAX).then_some((start, end))
}
async fn handle(
    State((s, remote)): State<(Arc<Server>, bool)>,
    ConnectInfo(client): ConnectInfo<SocketAddr>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    h: HeaderMap,
) -> Result<Response, Status> {
    let policy = s.policy();
    let route = uri.path();
    let nbd = !remote && route.starts_with("/nbd/");
    // 只有公共包允许 dfdaemon 和种子节点回源，且必须持有当前请求的短时凭证。
    let grant = if remote && h.contains_key("x-osb-grant") {
        let token = h
            .get("x-osb-grant")
            .and_then(|v| v.to_str().ok())
            .ok_or(Status::FORBIDDEN)?;
        let g = s
            .capabilities
            .lock()
            .unwrap()
            .get(token)
            .cloned()
            .ok_or(Status::FORBIDDEN)?;
        if !g.allows(route, 0, 0)
            || policy["p2p"] != true
            || policy["paused"] == true
            || policy["originFallback"] == false
        {
            return Err(Status::FORBIDDEN);
        }
        Some(g)
    } else {
        None
    };
    let upload = remote && grant.is_none();
    let path = if upload {
        let std::net::IpAddr::V4(ip) = client.ip() else {
            return Err(Status::FORBIDDEN);
        };
        if method != Method::GET
            || policy["uploads"] != true
            || policy["paused"] == true
            || !policy["readers"]
                .as_array()
                .is_some_and(|v| v.iter().any(|r| r == &ip.to_string()))
            || !proof::allows(&s, &policy, &h, route, ip)
        {
            return Err(Status::FORBIDDEN);
        }
        route
    } else if nbd {
        let auth = h.get("authorization").ok_or(Status::FORBIDDEN)?;
        let expected = s.auth.as_ref().ok_or(Status::FORBIDDEN)?;
        if !bool::from(expected.as_bytes().ct_eq(auth.as_bytes())) {
            return Err(Status::FORBIDDEN);
        }
        &route[4..]
    } else if grant.is_some() {
        route
    } else {
        return Err(Status::FORBIDDEN);
    };
    let entry = s
        .entries
        .lock()
        .unwrap()
        .get(path)
        .cloned()
        .ok_or(Status::NOT_FOUND)?;
    if upload && entry.verified.is_none() {
        return Err(Status::NOT_FOUND);
    }
    let size = entry.size;
    let mut resp = Response::builder()
        .header("accept-ranges", "bytes")
        .header("content-type", "application/octet-stream");
    let empty = || axum::body::Body::empty();
    if method == Method::HEAD {
        return Ok(resp.header("content-length", size).body(empty()).unwrap());
    }
    // Ubuntu 24.04 的 nbdkit-curl 以 offset+count 作为含末端的 Range 上限。
    // 仅对已认证的本机扇区读取兼容这个多出的字节，不放宽对端的分片边界。
    let Some((start, end)) = source_range(&h, size, nbd) else {
        return Ok(resp
            .status(416)
            .header("content-range", format!("bytes */{size}"))
            .body(empty())
            .unwrap());
    };
    if grant.as_ref().is_some_and(|g| !g.allows(route, start, end)) {
        return Err(Status::FORBIDDEN);
    }
    // 回调、前台与共享分别限流，避免所有前台请求都在等待自己的回源回调。
    let pool = if upload {
        &s.remote
    } else if nbd {
        &s.local
    } else {
        &s.callback
    };
    let _permit = pool
        .try_acquire()
        .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
    let budget = if nbd {
        &s.foreground_bytes
    } else {
        &s.background_bytes
    };
    let bytes = budget
        .clone()
        .try_acquire_many_owned((end - start + 1) as u32)
        .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
    let request = fetch::Request {
        server: &s,
        path,
        entry: &entry,
        start,
        end,
        policy: &policy,
    };
    let result = timeout(Duration::from_secs(18), async {
        if let Some(g) = grant {
            ensure!(g.allows(route, start, end));
            let cell = if end == 0 { &g.probe } else { &*g.piece };
            // 多个 seed 同时要求相同分片也只签一次 S3 请求，只占一次共享回源预算。
            cell.get_or_init(|| async { request.origin().await.ok() })
                .await
                .clone()
                .context("seed origin failed")
        } else if upload {
            request.upload().await
        } else {
            request.read().await
        }
    })
    .await
    .map_err(|_| Status::GATEWAY_TIMEOUT)?
    .map_err(|_| Status::BAD_GATEWAY)?;
    resp = resp
        .status(206)
        .header("content-length", result.len())
        .header("content-range", format!("bytes {start}-{end}/{size}"));
    Ok(resp
        .body(
            Bytes::from_owner(Payload {
                data: result,
                _permit: bytes,
            })
            .into(),
        )
        .unwrap())
}
