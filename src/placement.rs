//! 执行节点使用 gVisor。额外登记的连接不改变当前执行能力。
use crate::{
    model::*,
    pools, quota,
    store::{Store, Tx, env_or, home},
};
use serde_json::{Value as V, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

pub fn region() -> String {
    // 本地安装不冒充某个云地域。多个 API 和 Worker 的运行环境不一致时拒绝调度。
    env_or("OPENSANDBOX_REGION", "local")
}

pub fn profile() -> V {
    json!({"architecture":std::env::consts::ARCH,"os":std::env::consts::OS,"region":region(),
        "backend":"local",
        "runtime":"gvisor","platform":"systrap","gpuCount":0,"gpu":false,
        "kvm":false,"nestedDocker":false,"privileged":false,"desktop":false})
}

pub(crate) fn pressure(resource: &str) -> Option<f64> {
    // Linux PSI 的 some.avg10 为十秒内至少有一个任务等待该资源的时间百分比。没有接口时保留未知。
    fs::read_to_string(format!("/proc/pressure/{resource}"))
        .ok()?
        .lines()
        .find(|l| l.starts_with("some "))?
        .split_whitespace()
        .find_map(|entry| entry.strip_prefix("avg10=")?.parse().ok())
}

fn executable(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn health(image: &str) -> V {
    let cache = home().join(".cache");
    let runner = executable(&cache.join("runsc"));
    // 历史模板和快照可能引用旧镜像。缓存来自本地已导入的只读镜像，仅上报有 Guest 的摘要目录。
    let mut images = Vec::new();
    if let Ok(entries) = fs::read_dir(cache.join("images")) {
        for entry in entries.flatten() {
            let digest = entry.file_name().to_string_lossy().into_owned();
            if digest.len() == 64
                && digest.bytes().all(|v| v.is_ascii_hexdigit())
                && executable(&entry.path().join("bin/opensandbox-guest"))
            {
                images.push(digest);
            }
        }
    }
    // 只上报已经验签、挂载的公共模板，私有工作区不会进入公开镜像列表。
    let mut public = crate::distribution::public_images();
    images.extend(public.iter().cloned());
    images.sort_unstable();
    images.dedup();
    // 仅管理员显式发布的别名可用于新模板，不能按缓存目录公开其他租户的镜像。
    let mut imports: Vec<_> = fs::read_dir(cache.join("imports"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .map(|s| s.trim().to_owned())
        .filter(|id| images.contains(id))
        .collect();
    public.retain(|id| id != image && !imports.contains(id));
    imports.extend(public);
    let guest = images.iter().any(|id| id == image);
    let cgroup = Path::new("/sys/fs/cgroup/cgroup.controllers").is_file();
    json!({"profile":profile(),"ready":runner && guest && cgroup,"runnerReady":runner,"imageCached":guest,
        "images":images,"imports":imports,
        "registries":if crate::builds::imports::enabled(){Some(crate::builds::registry::registries())}else{None},"hostKernel":fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|s|s.trim().to_owned()),
        "pressurePercent10s":{"cpu":pressure("cpu"),"memory":pressure("memory"),"io":pressure("io")}})
}

pub fn ready(health: &V) -> bool {
    let actual = &health["placement"];
    actual["ready"] == true && actual["profile"] == profile()
}

async fn limits(st: &Store, u: &User) -> Result<V> {
    let (account, team): (V, V) = sqlx::query_as(
        "SELECT a.limits,t.quota FROM accounts a JOIN teams t ON t.account=a.id
        WHERE a.id=$1 AND t.id=$2",
    )
    .bind(&u.account)
    .bind(&u.team)
    .fetch_one(&st.db)
    .await?;
    let mut limits = quota::effective(&account, &team);
    // 此处表示单实例允许同时在途的命令上限，不承诺并行执行，也不预留未来的并发租约。
    limits["perSandbox"] = json!(
        (quota::allowed(&limits, "commandConcurrency").min(quota::allowed(&account, "concurrency"))
            as i64)
            .min(quota::SESSION_QUEUE)
    );
    Ok(limits)
}

pub fn allowed(pool: &V, account: &str) -> bool {
    pool["accounts"]
        .as_array()
        .is_some_and(|a| a.is_empty() || a.iter().any(|id| id == account))
}

pub async fn describe(st: &Store, u: &User) -> Result<V> {
    // 只返回当前工作区的限制和授权池。宿主压力、缓存摘要、节点地址及其他账号的分配情况仅供内部诊断。
    let pools: Vec<V> = pools::overview(st)
        .await?
        .into_iter()
        .filter(|p| allowed(p, &u.account))
        .map(|p| {
            json!({"poolID":p["id"],"name":p["name"],"discovery":p["kind"],
            "connected":p["fresh"]==true && p["probe"]["connected"]==true,
            "execution":p["execution"],"admission":p["admission"],"available":p["readyNodes"]!=0,
            "profile":p["profile"]})
        })
        .collect();
    let limits = limits(st, u).await?;
    let mut requirements = profile();
    requirements["concurrency"] = limits["perSandbox"].clone();
    Ok(
        json!({"requirements":requirements,"pools":pools,"limits":limits,
        "hostRequirements":{"distribution":"Ubuntu 24.04","cgroup":2,"kernelFeatures":["namespaces","seccomp","tmpfs"]},
        "minimum":{"cpuCount":0.25,"memoryMB":128,"diskSizeMB":16}}),
    )
}

fn unsupported(key: &str, message: impl Into<String>) -> Fault {
    let mut err = Fault::new(400, "unsupported", message);
    err.metric = Some(key.into());
    err
}

// 同步、异步和预热领取前统一校验。任何不满足的条件均不得降级为默认规格。
pub async fn check(st: &Store, u: &User, b: &V) -> Result<Option<String>> {
    for (key, supported) in profile().as_object().unwrap() {
        if let Some(value) = b.get(key)
            && value != supported
        {
            return Err(unsupported(
                key,
                format!("当前执行环境仅支持 {key}={supported}"),
            ));
        }
    }
    if let Some(requested) = b.get("concurrency") {
        let bound = limits(st, u).await?["perSandbox"].as_i64().unwrap();
        if !requested.as_i64().is_some_and(|v| v >= 1 && v <= bound) {
            return Err(unsupported(
                "concurrency",
                format!("单实例命令并发须为正整数，当前上限为 {bound}"),
            ));
        }
    }
    match &b["poolID"] {
        V::Null => Ok(None),
        V::String(s) if s.is_empty() => Ok(None),
        V::String(s) if safe_id(s) => Ok(Some(s.clone())),
        _ => Err(Fault::bad("资源池 ID 无效")),
    }
}

pub fn affinity(pool: &str, origin: Option<&str>) -> Result<()> {
    if Some(pool) != origin {
        return Err(unsupported("poolID", "当前快照和分叉只能在原资源池恢复"));
    }
    Ok(())
}

pub async fn cached(tx: &mut Tx<'_>, node: &str, image: &str) -> Result<()> {
    // 调度事务已持有节点锁，失败会连同本次速率记录一起回滚，不能隐式换成新版本镜像。
    let found: bool = sqlx::query_scalar(
        "SELECT coalesce((health->'placement'->'images') ? $2,false)
        FROM nodes WHERE id=$1",
    )
    .bind(node)
    .bind(image)
    .fetch_one(&mut **tx)
    .await?;
    if !found {
        let mut err = Fault::new(503, "capacity", "当前执行节点没有缓存指定版本的镜像");
        err.metric = Some("templateID".into());
        return Err(err);
    }
    Ok(())
}

pub async fn pool(tx: &mut Tx<'_>, u: &User, uid: &str) -> Result<()> {
    // 此检查只解释指定池为何不能承接请求。节点及权限仍须在分配事务的行锁内重验。
    let state: Option<String> = sqlx::query_scalar(
        "SELECT CASE
        WHEN p.kind<>'gvisor' THEN 'probe'
        WHEN p.mode<>'ready' THEN 'paused'
        WHEN p.checked<=$3 OR (p.probe->>'connected')::boolean IS NOT TRUE THEN 'disconnected'
        WHEN NOT EXISTS(SELECT 1 FROM nodes n WHERE n.pool=p.id AND n.heartbeat>$4) THEN 'offline'
        WHEN NOT EXISTS(SELECT 1 FROM nodes n WHERE n.pool=p.id AND n.heartbeat>$4 AND n.mode='ready') THEN 'paused'
        ELSE 'ready' END
        FROM pools p WHERE p.id=$1 AND (p.accounts='[]'::jsonb OR p.accounts ? $2)",
    )
    .bind(uid)
    .bind(&u.account)
    .bind(now()-120.)
    .bind(now()-15.)
    .fetch_optional(&mut **tx)
    .await?;
    let message = match state.as_deref() {
        Some("ready") => return Ok(()),
        Some("probe") => "该资源池仅探测连接，没有注册执行节点",
        Some("offline") => "该资源池没有在线执行节点",
        Some("paused") => "该资源池或其在线节点已停止调度",
        Some("disconnected") => "资源池连接探测失败或已过期",
        _ => "资源池不存在或当前账号未获授权",
    };
    let mut err = Fault::new(503, "capacity", message);
    err.metric = Some("poolID".into());
    Err(err)
}
