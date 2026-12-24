//! 调度只占用短事务。runsc I/O 在 Worker 执行，永不持有配额行锁。
use crate::{
    model::*,
    quota::{account_lock, allocations, allowed},
    store::{Store, Tx},
    worker::Endpoint,
};
use serde_json::{Value as V, json};

pub fn node_limits() -> V {
    if std::env::var("OPENSANDBOX_REMOTE_WORKER").as_deref() == Ok("1") {
        // 外接节点首次登记按可分配资源设上限，已有节点重启时保留管理员配置。
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let memory = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|info| {
                info.lines()
                    .find_map(|line| line.strip_prefix("MemAvailable:"))?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or_default()
            / 1024;
        let disk = crate::disk::space(&crate::store::state_root())
            .map_or(0, |(_, free)| free.saturating_sub(MIN_FREE) / MIB);
        // 并发上限沿用本地策略，低配机器还要能容纳对应数量的最小规格。
        let active = 4_u64.min(memory / 128).min(disk / 16);
        return json!({"active":active,"cpuCount":cores,"memoryMB":memory,"diskSizeMB":disk});
    }
    json!({"active":4,"cpuCount":std::thread::available_parallelism().map_or(4,usize::from).max(2),
        "memoryMB":6144,"diskSizeMB":6144})
}

#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Create,
    Wake,
    Live,
    Paused,
}
pub struct Allocation {
    pub node: String,
    pub worker: Endpoint,
    pub pool: String,
    pub image: String,
}

pub(crate) async fn reserve(
    tx: &mut Tx<'_>,
    owner: (&str, &str),
    target: Shape,
    change: Change,
    sid: &str,
    pin: Option<&str>,
    pool: Option<&str>,
    request: Option<&Config>,
) -> Result<Allocation> {
    // 先账号再节点，全入口锁序一致。不同账号可独立申请，只有同一节点上的预留互斥。
    let (account, team) = owner;
    let limits = account_lock(tx, account, true).await?;
    let live_request = change != Change::Paused;
    let opening = matches!(change, Change::Create | Change::Wake);
    // 创建、恢复按整机计入滚动窗口，运行中扩容只记新增核数，暂停时改规格推迟到恢复。
    let growth = match change {
        Change::Create | Change::Wake => target.cpu,
        Change::Paused => 0.,
        Change::Live => {
            let cpu: f64 = sqlx::query_scalar("SELECT cpu FROM sessions WHERE id=$1 AND team=$2")
                .bind(sid)
                .bind(team)
                .fetch_one(&mut **tx)
                .await?;
            (target.cpu - cpu).max(0.)
        }
    };
    // 账号是所有工作区的硬总额，工作区只需再核对显式设置的分额。
    let rows = allocations(&mut **tx, account, Some(team), sid).await?;
    for (id, _, overrides, usage) in rows.into_iter().rev() {
        let caps = if id.is_empty() { &limits } else { &overrides };
        for (key, add) in [
            ("sessions", if change == Change::Create { 1. } else { 0. }),
            ("active", if live_request { 1. } else { 0. }),
            ("cpuCount", target.cpu),
            ("memoryMB", target.memory as f64),
            ("diskSizeMB", target.disk as f64),
            ("coresPerMinute", growth),
        ] {
            if add == 0. || (!id.is_empty() && caps.get(key).is_none()) {
                continue;
            }
            let used = if !live_request && matches!(key, "cpuCount" | "memoryMB") {
                0.
            } else {
                allowed(&usage, key)
            };
            if used + add > allowed(caps, key) {
                return Err(Fault::limit(key, !id.is_empty()));
            }
            // 仅扣除其他工作区未使用的预留名额，已运行的部分已计入账号用量。
            if id.is_empty()
                && key == "active"
                && used + add + allowed(&usage, "heldActive") > allowed(caps, key)
            {
                return Err(Fault::limit("reservedActive", true));
            }
        }
    }
    // 新建、唤醒和扩容统一执行准入。候选可能正在停调，拿到节点锁后用同一谓词重验。
    let eligible = " FROM nodes n JOIN pools p ON n.pool=p.id
        WHERE n.heartbeat>$1 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
        AND ($2::text IS NULL OR n.id=$2) AND n.mode='ready' AND p.mode='ready'
        AND (p.accounts='[]'::jsonb OR p.accounts ? $3) AND ($4::text IS NULL OR p.id=$4)
        AND p.checked>$5 AND (p.probe->>'connected')::boolean IS TRUE";
    let nodes: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT n.id {eligible}
        AND ($6::text IS NULL OR n.image=$6 OR (n.health->'placement'->'images') ? $6)
        ORDER BY EXISTS(SELECT 1 FROM image_cache_entries e JOIN image_cache_rules r ON r.template=e.template
            WHERE e.node=n.id AND e.instance=n.instance AND e.team=$7 AND e.template=$8 AND e.build=$9
            AND e.revision=r.revision AND e.status='ready' AND e.touched>$10) DESC,
            (SELECT count(*) FROM sessions s WHERE s.node=n.id AND s.active),n.id"
    ))
    .bind(now() - 15.)
    .bind(pin)
    .bind(account)
    .bind(pool)
    .bind(now() - 120.)
    .bind(request.map(|c|c.image.as_str()).filter(|s|!s.is_empty() && !crate::builds::image::remote()))
    .bind(team).bind(request.map(|c|&c.template)).bind(request.map(|c|&c.build)).bind(now()-120.)
    .fetch_all(&mut **tx)
    .await?;
    let mut rejection = Fault::capacity();
    let mut missing_runtime = false;
    for node in nodes {
        let Some((port,cap,health,pool_id,image,instance))=sqlx::query_as::<_,(i32,V,V,String,String,String)>(
            &format!("SELECT n.port,n.limits,n.health,n.pool,n.image,n.instance {eligible} FOR UPDATE OF n FOR SHARE OF p"))
            .bind(now()-15.).bind(&node).bind(account).bind(pool).bind(now()-120.).fetch_optional(&mut **tx).await? else {continue};
        // 执行能力以节点最近一次心跳为准，连接探测不能替代运行时和镜像就绪检查。
        if health["runtimeAvailable"] == false {
            missing_runtime = true;
            continue;
        }
        if !crate::placement::ready(&health) {
            rejection.metric = Some("runtime".into());
            continue;
        }
        if opening && !crate::placement::enough_memory(&health, target.memory) {
            rejection.metric = Some("memoryMB".into());
            continue;
        }
        let (running,c,m,d):(i64,f64,i64,i64)=sqlx::query_as(
            "SELECT count(*) FILTER (WHERE active),coalesce(sum(cpu),0),coalesce(sum(memory_mb),0)::bigint,
            coalesce(sum(disk_mb) FILTER (WHERE active),0)::bigint
            FROM sessions WHERE node=$1 AND id<>$2 AND state<>'deleted' AND (active OR doc->'cfg' ? 'autoscaling')")
            .bind(&node).bind(sid).fetch_one(&mut **tx).await?;
        let free = health["storageFree"].as_u64().unwrap_or_default();
        if live_request && running as f64 >= allowed(&cap, "active") {
            rejection.metric = Some("active".into());
            continue;
        }
        if opening && free < MIN_FREE * (running + 1) as u64 {
            rejection.metric = Some("storageFree".into());
            continue;
        }
        if let Some((key, _, _)) = [
            ("cpuCount", c, target.cpu),
            ("memoryMB", m as f64, target.memory as f64),
            ("diskSizeMB", d as f64, target.disk as f64),
        ]
        .iter()
        .find(|(key, used, add)| {
            (if live_request { *used } else { 0. }) + *add > allowed(&cap, key)
        }) {
            rejection.metric = Some((*key).into());
            continue;
        }
        // 配置缺失时在提交准入与实例之前拒绝，避免生成没有可达执行进程的首单或预热领取。
        let worker = Endpoint::registered(&node, port, instance)?;
        if growth > 0. {
            sqlx::query("INSERT INTO admissions(account,team,ts,cores,resize_sid) VALUES($1,$2,extract(epoch FROM clock_timestamp()),$3,$4)")
                .bind(account)
                .bind(team)
                .bind(growth)
                .bind((change == Change::Live).then_some(sid))
                .execute(&mut **tx)
                .await?;
        }
        return Ok(Allocation {
            node,
            worker,
            pool: pool_id,
            image,
        });
    }
    Err(if missing_runtime {
        Fault::isolation()
    } else {
        rejection
    })
}

pub enum Created {
    New(Box<Session>, Endpoint),
    Retry(Box<Session>),
}
pub async fn allocate(
    st: &Store,
    u: &User,
    mut cfg: Config,
    idem: Option<&str>,
    body: &V,
    rid: &str,
) -> Result<Created> {
    u.check_creation(&cfg)?;
    if cfg.autoscaling.is_some() {
        if cfg.trial || cfg.source.is_some() || (cfg.warm.is_some() && crate::ack::enabled()) {
            return Err(Fault::bad("仅新建普通沙箱支持自动伸缩"));
        }
        if crate::resize::autoscaling_engine().is_none() {
            return Err(Fault::new(503, "vpa_unavailable", "集群未启用自动伸缩"));
        }
    }
    let key = idem.map(digest);
    // 不同 SDK 序列化同一对象的键顺序可能不同。数组顺序保留，键排序再计算指纹。
    let mut normalized = body.clone();
    normalized.sort_all_objects();
    let fingerprint = digest(normalized.to_string());
    let mut tx = st.db.begin().await?;
    if let Some(k) = &key {
        // 同一 Team 的同一幂等键在不同 API 实例间也只允许一个创建者。
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("{}:{k}", u.team))
            .execute(&mut *tx)
            .await?;
        if let Some((doc, fp)) = sqlx::query_as::<_, (V, String)>(
            "SELECT doc,fingerprint FROM sessions WHERE team=$1 AND idem=$2",
        )
        .bind(&u.team)
        .bind(k)
        .fetch_optional(&mut *tx)
        .await?
        {
            if fp != fingerprint {
                return Err(Fault::conflict("相同幂等键的请求内容不一致"));
            }
            let s: Session = serde_json::from_value(doc)?;
            // 幂等请求可能来自工作区内另一凭据，旧模板名称也可能已经指向新模板。
            u.check_creation(&s.cfg)?;
            u.check_instance(&s)?;
            return Ok(Created::Retry(Box::new(s)));
        }
    }
    // 先复核 OCI 授权；只有本机独占的旧版制品才固定到导入节点。
    let mut pin = crate::oci::pin(&mut tx, &u.team, &cfg, &body["expectedArtifactDigest"]).await?;
    if let Some(pool) = cfg.pool.as_deref() {
        crate::placement::pool(&mut tx, u, pool).await?;
    }
    if cfg.warm.is_some() {
        crate::prewarm::room(&mut tx, u, &cfg, body["fillTo"].as_i64().unwrap_or(0)).await?;
    } else if let Some(claim) =
        crate::prewarm::take(&mut tx, u, &cfg, key.as_deref(), &fingerprint, rid).await?
    {
        tx.commit().await?;
        return Ok(claim);
    }
    // 卷和快照有节点亲和性。共享存储接入前不能静默在另一节点新建空目录。
    let mut refs: Vec<&str> = cfg.mounts.iter().map(|m| m.id.as_str()).collect();
    if let Some(src) = &cfg.source {
        refs.push(src)
    }
    refs.sort_unstable();
    for object in refs {
        let obj:V=sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind IN ('volume','snapshot') FOR SHARE")
            .bind(&u.team).bind(object).fetch_one(&mut *tx).await?;
        crate::catalog::check_mount_access(&obj)?;
        if obj["status"] != "ready" {
            return Err(Fault::conflict("挂载卷或快照尚未就绪"));
        }
        if obj["kind"] == "snapshot" && obj["expiresAt"].as_f64().unwrap_or(0.) <= now() {
            return Err(Fault::conflict("快照已过期"));
        }
        if let Some(node) = obj["node"].as_str() {
            if pin.as_deref().is_some_and(|p| p != node) {
                return Err(Fault::conflict("资源位于不同执行节点"));
            }
            pin = Some(node.to_owned());
        }
    }
    let alloc = reserve(
        &mut tx,
        (&u.account, &u.team),
        cfg.reserved_shape(),
        Change::Create,
        "",
        pin.as_deref(),
        cfg.pool.as_deref(),
        Some(&cfg),
    )
    .await?;
    cfg.pool = Some(alloc.pool);
    if cfg.image.is_empty() {
        cfg.image = alloc.image;
    } else if cfg.image != alloc.image && !crate::builds::image::remote() {
        crate::placement::cached(&mut tx, &alloc.node, &cfg.image).await?;
    }
    let shape = cfg.reserved_shape();
    let mut s = Session::new(u, alloc.node, cfg);
    s.startup = if s.cfg.source.is_some() {
        json!({"layer":"snapshot"})
    } else {
        json!({"layer":"image","reason":if s.cfg.warm.is_some(){"preparing"}else if s.cfg.trial{"build"}
            else if !s.cfg.env.is_empty()||!s.cfg.mounts.is_empty(){"isolated"}else{"no_matching_slot"}})
    };
    sqlx::query("INSERT INTO sessions(id,account,team,node,state,template,cpu,memory_mb,disk_mb,active,doc,idem,
        fingerprint,created,changed) VALUES($1,$2,$3,$4,'starting',$5,$6,$7,$8,true,$9,$10,$11,$12,$12)")
        .bind(&s.id).bind(&u.account).bind(&u.team).bind(&s.node).bind(&s.cfg.template).bind(shape.cpu)
        .bind(shape.memory).bind(shape.disk).bind(json!(&s)).bind(key).bind(fingerprint).bind(s.created)
        .execute(&mut *tx).await?;
    Store::event(&mut tx, &s, "scheduled", rid, 0).await?;
    tx.commit().await?;
    Ok(Created::New(Box::new(s), alloc.worker))
}

pub async fn change(
    st: &Store,
    s: &mut Session,
    mode: Change,
    target: Shape,
    rid: &str,
) -> Result<()> {
    let mut tx = st.db.begin().await?;
    // 恢复和新建持相同的共享锁，直到 active 与当前代次提交。挂载停用在扣额之前就要拒绝。
    if let Some(bounds) = s.cfg.autoscaling {
        // 本机控制器只在创建时已预留的上下限内调整，手动变配由 Worker 入口拒绝。
        let local = mode == Change::Live
            && !crate::ack::enabled()
            && target.max(bounds.min) == target
            && target.max(bounds.max) == bounds.max;
        if mode != Change::Wake && !local {
            return Err(Fault::conflict("自动伸缩实例不支持手动变配"));
        }
        if crate::resize::autoscaling_engine().is_none() {
            return Err(Fault::new(503, "vpa_unavailable", "集群未启用自动伸缩"));
        }
    }
    if mode == Change::Wake {
        for mount in &s.cfg.mounts {
            let obj: V = sqlx::query_scalar(
                "SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='volume' FOR SHARE",
            )
            .bind(&s.team)
            .bind(&mount.id)
            .fetch_one(&mut *tx)
            .await?;
            crate::catalog::check_mount_access(&obj)?;
        }
    }
    // 纯缩容不会占用新配额，运维停调和租户限新增期间也允许归还资源。
    if mode == Change::Wake
        || (s.cfg.autoscaling.is_none() && target.max(s.cfg.shape) != s.cfg.shape)
    {
        reserve(
            &mut tx,
            (&s.account, &s.team),
            if mode == Change::Wake {
                s.cfg.reserved_shape()
            } else {
                target
            },
            mode,
            &s.id,
            Some(&s.node),
            s.cfg.pool.as_deref(),
            None,
        )
        .await?;
        if mode == Change::Wake && !crate::builds::image::remote() {
            crate::placement::cached(&mut tx, &s.node, &s.cfg.image).await?;
        }
    }
    let (state, event) = match mode {
        Change::Wake => ("resuming", "restore_begin"),
        Change::Live => {
            s.resizing = Some(target);
            ("resizing", "resize_begin")
        }
        Change::Paused => {
            s.cfg.shape = target;
            s.finish_resize("deferred", None);
            ("paused", "resize_paused")
        }
        Change::Create => unreachable!(),
    };
    Store::transition(&mut tx, s, state, event, rid, 0).await?;
    tx.commit().await?;
    Ok(())
}
