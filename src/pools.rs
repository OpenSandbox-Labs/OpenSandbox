//! 资源池发现和准入。基础设施连接只用来探测容量，代码始终交给已注册且心跳新鲜的 Worker。
use crate::{model::*, store::*};
use openssl::symm::{Cipher, decrypt_aead, encrypt_aead};
use reqwest::Client;
use serde_json::{Value as V, json};
use std::{net::IpAddr, time::Duration};

pub fn executor_namespace() -> Result<String> {
    let ns = env_or("OPENSANDBOX_K8S_NAMESPACE", "opensandbox-sandboxes");
    if !(1..=63).contains(&ns.len())
        || !ns
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(Fault::worker("执行命名空间无效"));
    }
    Ok(ns)
}

pub async fn registration(tx: &mut Tx<'_>, node: &str) -> Result<String> {
    // 归属以已登记节点为准，环境变量仅用于第一次注册，不能在重启时绕过管理员的调度策略。
    let existing: Option<String> =
        sqlx::query_scalar("SELECT pool FROM nodes WHERE id=$1 FOR UPDATE")
            .bind(node)
            .fetch_optional(&mut **tx)
            .await?;
    let requested = std::env::var("OPENSANDBOX_POOL_ID").ok();
    // SSH 安装参数只决定首次归属，重启时跟随管理员在数据库中完成的迁移。
    if std::env::var("OPENSANDBOX_REMOTE_WORKER").as_deref() == Ok("1")
        && let Some(current) = &existing
    {
        return Ok(current.clone());
    }
    if let (Some(current), Some(target)) = (&existing, &requested)
        && current != target
    {
        return Err(Fault::conflict("指定资源池与已登记归属不符"));
    }
    let id = existing
        .or(requested)
        .unwrap_or_else(|| "pool-local".to_string());
    let cluster = crate::ack::enabled();
    if id != "pool-local" {
        if cluster {
            return Err(Fault::conflict("Kubernetes 控制器只能注册到内置执行池"));
        }
        return Ok(id);
    }
    let (kind, cfg): (String, V) =
        sqlx::query_as("SELECT kind,config FROM pools WHERE id=$1 FOR UPDATE")
            .bind(&id)
            .fetch_one(&mut **tx)
            .await?;
    let (next, name, config) = if cluster {
        (
            "kubernetes",
            "Kubernetes · gVisor",
            json!({"namespace":executor_namespace()?}),
        )
    } else {
        ("gvisor", "本机 gVisor", json!({}))
    };
    if kind == next && cfg == config {
        return Ok(id);
    }
    // 旧版 Docker 内置池实际由本机 gVisor 执行。其他跨后端或命名空间的切换不能接管旧会话与存储。
    if cluster || kind == "kubernetes" {
        let pinned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM nodes n WHERE n.pool=$1 AND (
            (n.heartbeat>$2 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time()))
            OR EXISTS(SELECT 1 FROM sessions s WHERE s.node=n.id AND s.state<>'deleted')
            OR EXISTS(SELECT 1 FROM objects o WHERE o.data->>'node'=n.id AND o.kind IN ('volume','snapshot'))))")
            .bind(&id).bind(now()-15.).fetch_one(&mut **tx).await?;
        if pinned {
            return Err(Fault::conflict(
                "旧执行池仍有在线节点、会话或存储，不能切换后端或命名空间",
            ));
        }
    }
    // 与节点接管共用事务。只迁移内置配置，保留账号白名单、停调状态、水位阈值和自定义名称。
    sqlx::query("UPDATE pools SET kind=$2,config=$3,credential=NULL,checked=0,probe='{}',
        name=CASE WHEN name IN ('本机 Docker','本机 gVisor','Kubernetes · gVisor') THEN $4 ELSE name END WHERE id=$1")
        .bind(&id).bind(next).bind(config).bind(name).execute(&mut **tx).await?;
    Ok(id)
}

pub(crate) fn seal(st: &Store, uid: &str, token: &str) -> Result<Vec<u8>> {
    let nonce = hex::decode(random(12)).unwrap();
    let key = openssl::sha::sha256(format!("pool:{}", st.signer).as_bytes());
    let mut tag = [0; 16];
    let data = encrypt_aead(
        Cipher::aes_256_gcm(),
        &key,
        Some(&nonce),
        uid.as_bytes(),
        token.as_bytes(),
        &mut tag,
    )
    .map_err(|_| Fault::busy())?;
    Ok([nonce, tag.to_vec(), data].concat())
}
pub(crate) fn open(st: &Store, uid: &str, secret: &[u8]) -> Result<String> {
    if secret.len() < 28 {
        return Err(Fault::bad("请配置 Kubernetes 只读令牌"));
    }
    let key = openssl::sha::sha256(format!("pool:{}", st.signer).as_bytes());
    let raw = decrypt_aead(
        Cipher::aes_256_gcm(),
        &key,
        Some(&secret[..12]),
        uid.as_bytes(),
        &secret[28..],
        &secret[12..28],
    )
    .map_err(|_| Fault::worker("资源池凭据校验失败"))?;
    String::from_utf8(raw).map_err(|_| Fault::busy())
}
fn endpoint(raw: &str) -> Result<String> {
    let parsed = url::Url::parse(raw).map_err(|_| Fault::bad("请填写完整的 HTTPS 地址"))?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
        || parsed.host().is_none()
    {
        return Err(Fault::bad(
            "集群地址须为 HTTPS 源站，不能包含路径、凭据或查询参数",
        ));
    }
    Ok(parsed.origin().ascii_serialization())
}
fn ratios(value: &V) -> Result<V> {
    if value.as_object().map(|v| v.len()) != Some(3)
        || !(1.0..=16.0).contains(&num(value, "cpu"))
        || !(1.0..=4.0).contains(&num(value, "memory"))
        || !(1.0..=4.0).contains(&num(value, "disk"))
    {
        return Err(Fault::bad(
            "请填写完整超卖比，CPU 为 1–16，内存和磁盘为 1–4",
        ));
    }
    Ok(value.clone())
}

// 只扩大可承诺的资源总量，保留并发硬上限、零容量停调和节点原始配置。
pub(crate) fn effective_limits(base: &V, ratios: &V) -> V {
    let mut result = base.clone();
    for (key, dimension) in [
        ("cpuCount", "cpu"),
        ("memoryMB", "memory"),
        ("diskSizeMB", "disk"),
    ] {
        result[key] = json!(num(base, key) * num(ratios, dimension));
    }
    result
}

pub async fn create(st: &Store, u: &User, b: &V, rid: &str) -> Result<V> {
    u.root()?;
    let overcommit = b
        .get("overcommit")
        .map(ratios)
        .transpose()?
        .unwrap_or_else(|| json!({"cpu":1,"memory":1,"disk":1}));
    let key = id("pool");
    let title = label(b, "name", 52)?;
    let provider = label(b, "kind", 16)?;
    let (cfg, secret) = match provider {
        "gvisor" => (json!({}), None),
        "docker" => (json!({"endpoint":"unix:///var/run/docker.sock"}), None),
        "kubernetes" => {
            let ep = endpoint(label(b, "endpoint", 250)?)?;
            let ns = label(b, "namespace", 63)?;
            if !ns
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            {
                return Err(Fault::bad("命名空间格式无效"));
            }
            let token = label(b, "token", 16384)?;
            let ca = b["ca"].as_str().unwrap_or("").trim();
            if !ca.is_empty() {
                reqwest::Certificate::from_pem(ca.as_bytes())
                    .map_err(|_| Fault::bad("CA 证书格式无效"))?;
            }
            (
                json!({"endpoint":ep,"namespace":ns,"ca":ca}),
                Some(seal(st, &key, token)?),
            )
        }
        _ => return Err(Fault::bad("资源池类型无效")),
    };
    let mut tx = st.db.begin().await?;
    sqlx::query(
        "INSERT INTO pools(id,name,kind,config,credential,created,overcommit) VALUES($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&key)
    .bind(title)
    .bind(provider)
    .bind(cfg)
    .bind(secret)
    .bind(now())
    .bind(&overcommit)
    .execute(&mut *tx)
    .await?;
    audit_tx(&mut tx, u, "pool.create", &key, title, rid).await?;
    tx.commit().await?;
    let mut result = check(st, &key).await?;
    result["overcommit"] = overcommit;
    Ok(result)
}
pub async fn update(st: &Store, u: &User, key: &str, body: &V, rid: &str) -> Result<V> {
    u.operator()?;
    let reason = label(body, "reason", 300)?;
    let mut tx = st.db.begin().await?;
    let (mut title, mut mode, mut threshold, mut accounts, kind, mut overcommit): (
        String,
        String,
        f64,
        V,
        String,
        V,
    ) = sqlx::query_as(
        "SELECT name,mode,threshold,accounts,kind,overcommit FROM pools WHERE id=$1 FOR UPDATE",
    )
    .bind(key)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(value) = body.get("overcommit") {
        u.root()?;
        overcommit = ratios(value)?;
    }
    if body.get("name").is_some() {
        title = label(body, "name", 52)?.into();
    }
    if body.get("mode").is_some() {
        mode = label(body, "mode", 16)?.into();
    }
    if !matches!(mode.as_str(), "ready" | "paused" | "draining") {
        return Err(Fault::bad("资源池状态无效"));
    }
    if let Some(t) = body["threshold"].as_f64() {
        if !(0.05..=1.).contains(&t) {
            return Err(Fault::bad("水位阈值需在 5% 到 100% 之间"));
        }
        threshold = t;
    }
    if body.get("accounts").is_some() {
        u.root()?;
        let ids: Vec<String> = serde_json::from_value(body["accounts"].clone())?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE id=ANY($1)")
            .bind(&ids)
            .fetch_one(&mut *tx)
            .await?;
        if count as usize != ids.len() {
            return Err(Fault::bad("授权账号不存在或重复"));
        }
        accounts = json!(ids);
    }
    let rotated = if body.get("token").is_some() && kind == "kubernetes" {
        u.root()?;
        if key == "pool-local" {
            return Err(Fault::bad("内置执行池凭据由部署环境提供"));
        }
        Some(seal(st, key, label(body, "token", 16384)?)?)
    } else {
        None
    };
    sqlx::query("UPDATE pools SET name=$2,mode=$3,threshold=$4,accounts=$5,overcommit=$7,credential=coalesce($6,credential),checked=CASE WHEN $6 IS NULL THEN checked ELSE 0 END WHERE id=$1")
        .bind(key).bind(&title).bind(&mode).bind(threshold).bind(accounts).bind(rotated).bind(&overcommit).execute(&mut *tx).await?;
    audit_tx(
        &mut tx,
        u,
        "pool.update",
        key,
        &format!("{mode} · {threshold} · {overcommit} · {reason}"),
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"id":key,"name":title,"mode":mode,"threshold":threshold,"overcommit":overcommit}))
}
pub async fn remove(st: &Store, u: &User, key: &str, body: &V, rid: &str) -> Result<V> {
    u.root()?;
    if key == "pool-local" {
        return Err(Fault::conflict("默认资源池不能移除"));
    }
    let reason = label(body, "reason", 300)?;
    let mut tx = st.db.begin().await?;
    // 仅清理未注册且已失败的安装记录，安装中的池不能被移除。
    sqlx::query("DELETE FROM ssh_workers WHERE pool=$1 AND (status='failed' OR (status='installing' AND updated<$2)) AND NOT EXISTS(SELECT 1 FROM nodes WHERE id=ssh_workers.node)")
        .bind(key).bind(now()-1800.).execute(&mut *tx).await?;
    let done = sqlx::query(
        "DELETE FROM pools WHERE id=$1 AND NOT EXISTS(SELECT 1 FROM nodes WHERE pool=$1) AND NOT EXISTS(SELECT 1 FROM ssh_workers WHERE pool=$1)",
    )
    .bind(key)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() != 1 {
        return Err(Fault::conflict("资源池仍有关联节点或已删除"));
    }
    audit_tx(&mut tx, u, "pool.delete", key, reason, rid).await?;
    tx.commit().await?;
    Ok(json!({}))
}

fn quantity(s: &V) -> f64 {
    let raw = s.as_str().unwrap_or("0");
    for (suffix, factor) in [
        ("Ki", 1024.),
        ("Mi", 1048576.),
        ("Gi", 1073741824.),
        ("Ti", 1099511627776.),
        ("n", 1e-9),
        ("u", 1e-6),
        ("m", 1e-3),
        ("M", 1e6),
        ("G", 1e9),
    ] {
        if let Some(v) = raw.strip_suffix(suffix) {
            return v.parse::<f64>().unwrap_or_default() * factor;
        }
    }
    raw.parse().unwrap_or_default()
}
async fn query(c: &Client, base: &str, path: &str, token: &str) -> Result<V> {
    let mut req = c.get(format!("{base}{path}"));
    if !token.is_empty() {
        req = req.bearer_auth(token)
    }
    let mut res = req
        .send()
        .await
        .map_err(|_| Fault::worker("连接失败，请检查地址、TLS 信任链和网络"))?;
    if !res.status().is_success() {
        return Err(Fault::worker(format!(
            "资源池接口返回 HTTP {}",
            res.status().as_u16()
        )));
    }
    let mut data = Vec::new();
    while let Some(part) = res
        .chunk()
        .await
        .map_err(|_| Fault::worker("读取探测结果失败"))?
    {
        if data.len() + part.len() > 8 * 1024 * 1024 {
            return Err(Fault::worker("探测响应过大"));
        }
        data.extend(&part);
    }
    Ok(serde_json::from_slice(&data)?)
}
async fn probe(st: &Store, key: &str, kind: &str, cfg: &V, token: Option<Vec<u8>>) -> Result<V> {
    if kind == "gvisor" || (key == "pool-local" && kind == "kubernetes") {
        // Kubernetes 的调度对象仍是控制器 Worker；物理节点和指标不可替代其会话路由与租约。
        let online: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM nodes WHERE pool=$1 AND heartbeat>$2
             AND heartbeat>=extract(epoch FROM pg_postmaster_start_time())
             AND health->'placement'->'profile'->>'backend'=$3",
        )
        .bind(key)
        .bind(now() - 15.)
        .bind(if kind == "kubernetes" {
            "kubernetes"
        } else {
            "local"
        })
        .fetch_one(&st.db)
        .await?;
        return Ok(json!({"kind":kind,"connected":online>0,"workers":online,
            "message":(online==0).then_some("资源池暂无在线执行进程")}));
    }
    let builder = Client::builder()
        .timeout(Duration::from_secs(4))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if kind == "docker" {
        // 只读固定的 Docker 版本和系统信息，拒绝任意 socket、路径或透传参数。
        let c = builder
            .unix_socket("/var/run/docker.sock")
            .build()
            .map_err(|_| Fault::busy())?;
        let info = query(&c, "http://localhost", "/info", "").await?;
        return Ok(
            json!({"connected":true,"version":info["ServerVersion"],"cores":info["NCPU"],
            "memoryBytes":info["MemTotal"],"containers":info["ContainersRunning"],"driver":info["Driver"]}),
        );
    }
    let base = cfg["endpoint"].as_str().ok_or_else(Fault::absent)?;
    // 仅信任部署管理员显式批准的控制面地址。防止用户输入被转发到本机、元数据或其他内网服务。
    if !env_or("OPENSANDBOX_CLUSTER_ENDPOINTS", "")
        .split(',')
        .any(|s| s.trim().trim_end_matches('/') == base)
    {
        return Err(Fault::bad(
            "该地址未加入 OPENSANDBOX_CLUSTER_ENDPOINTS，尚未发送任何凭据",
        ));
    }
    let host = url::Url::parse(base)
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned();
    if host
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified() || ip.is_multicast())
    {
        return Err(Fault::bad("地址无效"));
    }
    let mut builder = builder;
    if let Some(ca) = cfg["ca"].as_str().filter(|s| !s.is_empty()) {
        builder = builder.tls_built_in_root_certs(false).add_root_certificate(
            reqwest::Certificate::from_pem(ca.as_bytes()).map_err(|_| Fault::bad("证书无效"))?,
        );
    }
    let c = builder.build().map_err(|_| Fault::busy())?;
    let token = open(st, key, &token.unwrap_or_default())?;
    let ns = cfg["namespace"].as_str().unwrap_or("default");
    let path = format!("/api/v1/namespaces/{ns}/pods?limit=500");
    let (nodes, pods) = tokio::try_join!(
        query(&c, base, "/api/v1/nodes?limit=500", &token),
        query(&c, base, &path, &token)
    )?;
    let mut cores = 0.;
    let mut mem = 0.;
    let mut ready = 0;
    let list = nodes["items"]
        .as_array()
        .ok_or_else(|| Fault::bad("节点返回格式无效"))?;
    for n in list {
        if n["spec"]["unschedulable"] != true
            && n["status"]["conditions"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|v| v["type"] == "Ready" && v["status"] == "True")
            })
        {
            let a = &n["status"]["allocatable"];
            cores += quantity(&a["cpu"]);
            mem += quantity(&a["memory"]);
            ready += 1;
        }
    }
    let mut data = json!({"connected":true,"cores":cores,"memoryBytes":mem,"nodes":list.len(),"ready":ready,
        "pods":pods["items"].as_array().map(Vec::len),"partial":!nodes["metadata"]["continue"].is_null() || !pods["metadata"]["continue"].is_null()});
    if let Ok(metrics) = query(&c, base, "/apis/metrics.k8s.io/v1beta1/nodes", &token).await
        && let Some(items) = metrics["items"].as_array()
    {
        data["actualCpu"] = json!(
            items
                .iter()
                .map(|m| quantity(&m["usage"]["cpu"]))
                .sum::<f64>()
        );
        data["actualMemory"] = json!(
            items
                .iter()
                .map(|m| quantity(&m["usage"]["memory"]))
                .sum::<f64>()
        );
    }
    Ok(data)
}
pub async fn check(st: &Store, key: &str) -> Result<V> {
    let (kind, cfg, secret): (String, V, Option<Vec<u8>>) =
        sqlx::query_as("SELECT kind,config,credential FROM pools WHERE id=$1")
            .bind(key)
            .fetch_one(&st.db)
            .await?;
    let mut result = probe(st, key, &kind, &cfg, secret.clone())
        .await
        .unwrap_or_else(|e| json!({"connected":false,"message":e.message}));
    result["id"] = json!(key);
    let res = sqlx::query(
        "UPDATE pools SET checked=$2,probe=$3 WHERE id=$1 AND credential IS NOT DISTINCT FROM $4
         AND kind=$5 AND config=$6",
    )
    .bind(key)
    .bind(now())
    .bind(&result)
    .bind(secret)
    .bind(kind)
    .bind(cfg)
    .execute(&st.db)
    .await?;
    if res.rows_affected() != 1 {
        return Err(Fault::conflict("探测期间资源池配置已变更"));
    }
    Ok(result)
}

pub mod forecast;

pub async fn overview(st: &Store) -> Result<Vec<V>> {
    // 批量取每个活跃实例最近一次采样。少一个样本就返回空值，避免把离线显示成零负载。
    let mut rows:Vec<V>=sqlx::query_scalar("WITH used AS (
        SELECT s.node,count(*) FILTER (WHERE s.active) AS active,sum(s.cpu) AS cpu,sum(s.memory_mb) AS memory,sum(s.disk_mb) FILTER (WHERE s.active) AS disk,
            count(v) AS sampled,count(v->>'cores') AS measured,sum((v->>'cores')::float8) AS cores,
            sum((v->>'memoryBytes')::bigint) AS ram,sum((v->>'diskBytes')::bigint) AS bytes
        FROM sessions s LEFT JOIN LATERAL (SELECT values_json v FROM samples a WHERE a.sid=s.id AND a.ts>$1
            ORDER BY ts DESC LIMIT 1) sample ON s.active WHERE s.state<>'deleted' AND (s.active OR s.doc->'cfg' ? 'autoscaling') GROUP BY s.node),
        members AS (SELECT n.pool,jsonb_agg(to_jsonb(n)-'instance'-'storage_id'||jsonb_build_object(
            'sshAddress',(SELECT host||':'||ssh_port FROM ssh_workers WHERE node=n.id),
            'missing',coalesce(u.active,0)-coalesce(u.measured,0),
            'online',n.heartbeat>$1,'allocated',jsonb_build_object('active',coalesce(u.active,0),
            'cpuCount',coalesce(u.cpu,0),'memoryMB',coalesce(u.memory,0),'diskSizeMB',coalesce(u.disk,0)),
            'actual',CASE WHEN n.heartbeat>$1 AND coalesce(u.active,0)=coalesce(u.sampled,0) THEN
            jsonb_build_object('cpuCount',CASE WHEN coalesce(u.active,0)=coalesce(u.measured,0) THEN coalesce(u.cores,0) END,
            'memoryBytes',coalesce(u.ram,0),'diskBytes',coalesce(u.bytes,0))
            ELSE NULL END) ORDER BY n.id) items FROM nodes n LEFT JOIN used u ON u.node=n.id GROUP BY n.pool)
        SELECT (to_jsonb(p)-'credential'-'config') || jsonb_build_object(
        'endpoint',config->'endpoint','namespace',config->'namespace','hasCredential',credential IS NOT NULL,
        'fresh',p.checked>$2,'nodes',coalesce(m.items,'[]'::jsonb))
        FROM pools p LEFT JOIN members m ON m.pool=p.id ORDER BY created")
        .bind(now()-15.).bind(now()-120.).fetch_all(&st.db).await?;
    for row in &mut rows {
        let mut total = json!({"active":0,"cpuCount":0,"memoryMB":0,"diskSizeMB":0});
        let mut base = total.clone();
        let pressure = row["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["online"] == true)
            .flat_map(|n| {
                ["cpu", "memory", "io"]
                    .map(|k| num(&n["health"]["placement"]["pressurePercent10s"], k))
            })
            .fold(0_f64, f64::max);
        let ratios = crate::scheduler::adaptive(&row["overcommit"], pressure);
        row["effectiveOvercommit"] = ratios.clone();
        let mut assigned = total.clone();
        let mut actual = json!({"cpuCount":0,"memoryBytes":0,"diskBytes":0});
        let mut online = 0;
        let mut ready = 0;
        let mut missing = 0;
        let mut saturated = 0;
        let mut unavailable = 0;
        let cluster = row["id"] == "pool-local" && row["kind"] == "kubernetes";
        let probe_only = row["kind"] != "gvisor" && !cluster;
        let mut profile = V::Null;
        let policy = if row["mode"] != "ready" {
            "paused"
        } else if row["fresh"] != true {
            "stale"
        } else if row["probe"]["connected"] != true {
            "disconnected"
        } else {
            "ready"
        };
        for n in row["nodes"].as_array_mut().unwrap() {
            let live = n["online"] == true;
            let prepared = crate::placement::ready(&n["health"]);
            if prepared && live {
                profile = n["health"]["placement"]["profile"].clone();
            }
            // 以产品允许的最小规格判断是否还可能接单。实际申请仍由调度事务按完整规格裁决。
            let mut blocked = vec![];
            let mut remaining = json!({});
            let effective = effective_limits(&n["limits"], &ratios);
            let factor = (100. - num(&n["limits"], "reservePercent")) / 100.;
            for (key, minimum) in [
                ("active", 1.),
                ("cpuCount", 0.25),
                ("memoryMB", 128.),
                ("diskSizeMB", 16.),
            ] {
                let free = num(&effective, key) * if key == "active" { 1. } else { factor }
                    - num(&n["allocated"], key);
                remaining[key] = json!(free.max(0.));
                if free < minimum {
                    blocked.push(key)
                }
            }
            if num(&n["health"], "storageFree")
                < MIN_FREE as f64 * (num(&n["allocated"], "active") + 1.) + (16 * MIB) as f64
            {
                blocked.push("storageFree");
            }
            if !crate::placement::enough_memory(&n["health"], 128) {
                blocked.push("memoryAvailable");
            }
            let state = if probe_only {
                "probe_only"
            } else if !live {
                "offline"
            } else if policy != "ready" {
                policy
            } else if n["mode"] != "ready" {
                "paused"
            } else if !prepared {
                blocked.push("runtime");
                "unavailable"
            } else if !blocked.is_empty() {
                "saturated"
            } else {
                "ready"
            };
            saturated += i32::from(state == "saturated");
            unavailable += i32::from(state == "unavailable");
            missing += n["missing"].as_i64().unwrap_or(0);
            n["remaining"] = remaining;
            n["blockedBy"] = json!(blocked);
            n["admission"] = json!(state);
            n["schedulable"] = json!(state == "ready");
            if live {
                online += 1;
            }
            if n["schedulable"] == true {
                ready += 1;
            }
            for k in ["active", "cpuCount", "memoryMB", "diskSizeMB"] {
                assigned[k] = json!(num(&assigned, k) + num(&n["allocated"], k));
                if live {
                    base[k] = json!(num(&base, k) + num(&n["limits"], k));
                    total[k] = json!(num(&total, k) + num(&effective, k))
                }
            }
            n["effectiveLimits"] = effective;
            if n["actual"].is_null() {
                actual = V::Null;
            }
            if !actual.is_null() {
                for k in ["cpuCount", "memoryBytes", "diskBytes"] {
                    actual[k] = if actual[k].is_null() || n["actual"][k].is_null() {
                        V::Null
                    } else {
                        json!(num(&actual, k) + num(&n["actual"], k))
                    };
                }
            }
        }
        let mut level = 0_f64;
        for key in ["active", "cpuCount", "memoryMB", "diskSizeMB"] {
            if num(&total, key) > 0. {
                level = level.max(num(&assigned, key) / num(&total, key))
            }
        }
        row["onlineNodes"] = json!(online);
        row["readyNodes"] = json!(ready);
        row["missing"] = json!(missing);
        row["saturatedNodes"] = json!(saturated);
        // 登记连接只负责发现，不把集群 API 的读权限解释为执行权限。
        row["execution"] = json!(if probe_only {
            "probe_only"
        } else if cluster {
            "kubernetes"
        } else {
            "local"
        });
        row["profile"] = profile;
        row["admission"] = json!(if policy != "ready" {
            policy
        } else if probe_only {
            "probe_only"
        } else if ready > 0 {
            "ready"
        } else if online == 0 {
            "offline"
        } else if saturated > 0 {
            "saturated"
        } else if unavailable > 0 {
            "unavailable"
        } else {
            "paused"
        });
        row["baseCapacity"] = base;
        row["capacity"] = total;
        row["allocated"] = assigned;
        row["actual"] = if online > 0 { actual } else { V::Null };
        row["watermark"] = if online > 0 { json!(level) } else { V::Null };
        let t = now();
        let history:Vec<(f64,V)>=sqlx::query_as("SELECT ts,allocated FROM watermarks WHERE pool=$1 AND ts BETWEEN $2 AND $3 ORDER BY ts")
            .bind(row["id"].as_str()).bind(t-300.).bind(t).fetch_all(&st.db).await?;
        row["forecast"] = forecast::plan(row, &history, t);
    }
    Ok(rows)
}
pub fn num(v: &V, k: &str) -> f64 {
    v[k].as_f64().unwrap_or_default()
}
