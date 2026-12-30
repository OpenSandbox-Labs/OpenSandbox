//! 调度只占用短事务。runsc I/O 在 Worker 执行，永不持有配额行锁。
use crate::{
    model::*,
    quota::{account_lock, allocations, allowed},
    store::{Store, Tx},
    worker::Endpoint,
};
use serde_json::{Value as V, json};

mod index;
pub(crate) use index::{accepts_load, adaptive_node, available_memory};
use std::sync::{LazyLock, RwLock};
static INDEX: LazyLock<RwLock<index::Index>> = LazyLock::new(Default::default);

// 每两秒拉取有重叠窗口的心跳增量，半分钟全量替换以清理下线节点和过期镜像。
pub async fn reconcile(st: Store) {
    let mut tick = 0;
    loop {
        let full = tick % 15 == 0;
        let result=sqlx::query_as::<_,(String,String,String,Vec<String>,f64)>(
            "SELECT id,coalesce(health#>>'{placement,profile,region}',''),pool,
             array_prepend(image,ARRAY(SELECT jsonb_array_elements_text(health#>'{placement,images}')
                UNION ALL SELECT jsonb_array_elements_text(health#>'{placement,privateImages}'))),heartbeat
             FROM nodes WHERE heartbeat>$1 AND mode='ready'")
            .bind(now()-if full{15.}else{5.}).fetch_all(&st.db).await;
        match result {
            Ok(rows) => {
                let mut replacement = index::Index::default();
                let mut current = (!full).then(|| INDEX.write().unwrap());
                let target = current.as_deref_mut().unwrap_or(&mut replacement);
                for (id, region, pool, images, ts) in rows {
                    target.update(id, region, pool, images, ts);
                }
                if full {
                    *INDEX.write().unwrap() = replacement;
                }
                tick = (tick + 1) % 15;
            }
            Err(error) => {
                tracing::warn!(%error,"调度索引刷新失败");
                tick = 0;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

// 每个小规格实例保留一份完整密封副本，另按 Worker 实际并行度留出原始副本。
// 原有大规格和迁入峰值预留不打折。捕获前 reserve_space 仍按实测净空原子预留两份。
pub(crate) fn snapshot_budget(active: u64, saved_mb: u64) -> u64 {
    let parallel = MIN_FREE * WORKER_IO_SLOTS as u64;
    (MIN_FREE * active).saturating_sub((saved_mb * MIB).saturating_sub(parallel))
}

pub(crate) const PAYLOAD_MB: i64 = ((MIN_FREE - CAPTURE_OVERHEAD) / MIB) as i64;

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
        let disk = crate::disk::space(&crate::disk::xfs::root())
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
    Claim,
    Migrate,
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
    select(tx, owner, target, change, sid, pin, pool, request, None).await
}

// 迁移时目标需同时容纳工作盘和还原副本，并给恢复进程保留峰值内存。租户只承担原规格。
fn restore_peak(mut shape: Shape) -> Shape {
    shape.memory += 64.max((shape.memory + 3) / 4);
    shape.disk *= 2;
    shape
}

pub(crate) fn migration_shape(s: &Session) -> Shape {
    restore_peak(s.cfg.reserved_shape())
}

pub(crate) async fn reserve_migration(
    tx: &mut Tx<'_>,
    s: &Session,
    target: &str,
    key: &str,
) -> Result<Allocation> {
    if s.node == target || s.cfg.pool.is_none() || key.is_empty() {
        return Err(Fault::capacity());
    }
    select(
        tx,
        (&s.account, &s.team),
        s.cfg.reserved_shape(),
        Change::Migrate,
        &s.id,
        Some(target),
        s.cfg.pool.as_deref(),
        Some(&s.cfg),
        Some(key),
    )
    .await
}

// 先拿卷的排他锁，再用新语句查看前一个持有者提交的会话。撤权与独占准入共用这个判断，
// 跨节点接管同一实例时排除自身，避免把所有权转移当成并发使用。
pub(crate) async fn volume_in_use(
    tx: &mut Tx<'_>,
    team: &str,
    sid: &str,
    id: &str,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM sessions WHERE team=$1 AND id<>$2 AND active
        AND doc->'cfg'->'mounts' @> $3::jsonb)",
    )
    .bind(team)
    .bind(sid)
    .bind(json!([{"id":id}]))
    .fetch_one(&mut **tx)
    .await?)
}

// 卷权限和独占状态必须与写入 active 或热挂载引用同事务。
async fn lock_volume(
    tx: &mut Tx<'_>,
    team: &str,
    sid: &str,
    m: &Mount,
    disk: i64,
) -> Result<String> {
    let lock = if m.shareable { "SHARE" } else { "UPDATE" };
    let row: V = sqlx::query_scalar(&format!(
        "SELECT data FROM objects WHERE team=$1 AND kind='volume' AND id=$2 FOR {lock}"
    ))
    .bind(team)
    .bind(&m.id)
    .fetch_one(&mut **tx)
    .await?;
    crate::catalog::check_mount_access(&row)?;
    // 从解析请求到扣减额度之间卷可能已扩缩容，不能拿旧容量预留工作盘。
    if m.path == "/home/user" && row["sizeMB"] != disk {
        return Err(Fault::conflict("工作目录卷容量已变化，请刷新后重试"));
    }
    if row["status"] != "ready"
        || (row["readOnly"] == true && !m.read_only)
        || (row["type"] == "shared") != m.shared
        || (row["shareable"] != false) != m.shareable
    {
        return Err(Fault::conflict("存储卷状态或权限已变化"));
    }
    if !m.shareable && volume_in_use(tx, team, sid, &m.id).await? {
        return Err(Fault::new(
            409,
            "volume_in_use",
            "独占卷已由其他活跃实例使用",
        ));
    }
    row[if m.shared { "pool" } else { "node" }]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Fault::conflict("存储卷缺少资源归属"))
}

// 热挂载无法重新调度，必须按已运行实例所在的节点复核资源池授权和共享文件系统。
pub(crate) async fn lock_mount(tx: &mut Tx<'_>, s: &Session, m: &Mount) -> Result<()> {
    let bound = lock_volume(tx, &s.team, &s.id, m, s.cfg.shape.disk).await?;
    if (m.shared && s.cfg.pool.as_ref() != Some(&bound)) || (!m.shared && s.node != bound) {
        return Err(Fault::conflict("存储卷不在当前执行节点或资源池"));
    }
    let allowed: bool = sqlx::query_scalar(
        "SELECT (p.accounts='[]'::jsonb OR p.accounts ? $2)
            AND (NOT $3 OR (n.pool=$4 AND n.health->'juicefs'='true'::jsonb) IS TRUE)
        FROM nodes n JOIN pools p ON n.pool=p.id WHERE n.id=$1 FOR SHARE OF n,p",
    )
    .bind(&s.node)
    .bind(&s.account)
    .bind(m.shared)
    .bind(&bound)
    .fetch_one(&mut **tx)
    .await?;
    if !allowed {
        return Err(Fault::conflict("当前节点无权或无法访问存储卷"));
    }
    Ok(())
}

async fn select(
    tx: &mut Tx<'_>,
    owner: (&str, &str),
    target: Shape,
    change: Change,
    sid: &str,
    pin: Option<&str>,
    pool: Option<&str>,
    request: Option<&Config>,
    recovery: Option<&str>,
) -> Result<Allocation> {
    let (account, team) = owner;
    // 新建、唤醒、离线接管、压力迁移都按固定顺序锁卷。共享卷的管理节点不限制执行节点。
    let mut pin = pin.map(str::to_owned);
    let mut pool = pool.map(str::to_owned);
    let mut shared = false;
    if let Some(cfg) = request {
        let mut mounts: Vec<_> = cfg.mounts.iter().collect();
        mounts.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        for m in mounts {
            let owner = lock_volume(tx, team, sid, m, target.disk).await?;
            let bound = if m.shared { &mut pool } else { &mut pin };
            if bound.as_ref().is_some_and(|id| *id != owner) {
                return Err(Fault::conflict("存储卷、快照与指定的节点或资源池不一致"));
            }
            *bound = Some(owner);
            shared |= m.shared;
        }
    }
    let (pin, pool) = (pin.as_deref(), pool.as_deref());
    // 先账号再节点，全入口锁序一致。不同账号可独立申请，只有同一节点上的预留互斥。
    let limits = account_lock(tx, account, true).await?;
    let live_request = change != Change::Paused;
    // 恢复峰值只影响目标节点，不能拿它和工作区额度作比较。
    let node_shape = if change == Change::Migrate {
        restore_peak(target)
    } else {
        target
    };
    // 创建、恢复按整机计入滚动窗口，运行中扩容只记新增核数，暂停时改规格推迟到恢复。
    let (growth, memory_growth, disk_growth) = match change {
        Change::Create | Change::Wake => (target.cpu, target.memory, target.disk),
        // 已有沙箱迁入不会新增租户用量，也不消耗第二次创建速率。
        Change::Migrate => (0., node_shape.memory, node_shape.disk),
        // 领取只接受已锁定且预留量完全相同的槽位，仍按目标规格复核账号和节点额度。
        Change::Claim | Change::Paused => (0., 0, 0),
        Change::Live => {
            let (cpu, memory, disk): (f64, i64, i64) = sqlx::query_as(
                "SELECT cpu,memory_mb,disk_mb FROM sessions WHERE id=$1 AND team=$2",
            )
            .bind(sid)
            .bind(team)
            .fetch_one(&mut **tx)
            .await?;
            (
                (target.cpu - cpu).max(0.),
                (target.memory - memory).max(0),
                (target.disk - disk).max(0),
            )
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
    // 只有请求共享卷时才要求 JuiceFS，选候选节点和加锁重验都绑定同一个条件。
    let eligible = " FROM nodes n JOIN pools p ON n.pool=p.id
        WHERE n.heartbeat>$1 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
        AND ($2::text IS NULL OR n.id=$2) AND n.mode='ready' AND p.mode='ready'
        AND (p.accounts='[]'::jsonb OR p.accounts ? $3) AND ($4::text IS NULL OR p.id=$4)
        AND p.checked>$5 AND (p.probe->>'connected')::boolean IS TRUE
        AND (NOT $6::boolean OR n.health->'juicefs'='true'::jsonb)";
    // 工作区对分片做最高随机权重选择，同一分片内先命中镜像，再优先填满已有节点。
    let digest = request.map(|c| c.image.as_str()).filter(|s| !s.is_empty());
    let image_filter = digest.filter(|_| !crate::builds::image::remote());
    let scope = crate::distribution::scope(team);
    let app = request.and_then(|c| c.artifact.as_ref()).map(|a| {
        let (_, id) = a.distribution_key(team);
        format!("{scope}/{id}")
    });
    // 指定池时直接用 PostgreSQL 的 pool_by_node 索引。副本的位图可能只含部分成员，
    // 只要旧节点仍能接单就不会走候选耗尽回退，会跳过刚入池的低压节点或压实目标。
    let mut hints = if pin.is_none() && pool.is_none() && app.is_none() {
        // 位图只给候选提示。私有域即使与公共镜像同摘要，也要按完整键单独查找。
        let index = INDEX.read().unwrap();
        let region = crate::placement::region();
        let since = now() - 15.;
        let mut nodes = index
            .candidates(&region, pool, image_filter, since)
            .unwrap_or_default();
        if let Some(id) = image_filter {
            let key = format!("{scope}/{id}");
            nodes.extend(
                index
                    .candidates(&region, pool, Some(&key), since)
                    .unwrap_or_default(),
            );
        }
        (!nodes.is_empty()).then_some(nodes)
    } else {
        None
    };
    let mut rejection = Fault::capacity();
    let mut missing_runtime = false;
    loop {
        // 原节点唤醒已经在同一事务持锁复查缓存，无需再按所有候选节点给镜像打分。
        let nodes: Vec<String> = if let Some(node) =
            pin.filter(|_| image_filter.is_none() || change == Change::Wake)
        {
            vec![node.to_owned()]
        } else {
            sqlx::query_scalar(&format!(
        "WITH fresh AS (
            SELECT r.*,src.pool,src.image AS base_image
            FROM distribution_reports r JOIN nodes src ON src.id=r.node AND src.instance=r.instance
            WHERE r.updated>$1 AND src.heartbeat>$1 AND src.mode='ready'
        ), manifests AS (
            -- 同摘要的清单在同一共享域内不可变。只取一次包列表，防止多节点重复累计。
            SELECT DISTINCT ON (i->>'scope',i->>'image') i->>'scope' AS scope,i->>'image' AS image,
                (i->>'bytes')::float8 AS bytes,i->'packIds' AS packs
            FROM fresh f CROSS JOIN LATERAL jsonb_array_elements(f.stats->'images') i
            WHERE i->>'scope' IN ('public',$13) AND i->>'image'=coalesce($12,f.base_image)
                AND (i->>'bytes')::float8>0
            ORDER BY i->>'scope',i->>'image',(i ? 'packIds') DESC,f.updated DESC
        ), hits AS (
            -- 精确命中已含本地共享包。其他模板只认同域内实际落盘且属于目标清单的包。
            SELECT f.node,f.pool,f.zone,m.scope,m.image,m.bytes,
                greatest(coalesce((i->>'cachedBytes')::float8,0),coalesce(shared.cached,0)) AS cached,
                coalesce((i->>'hotCachedBytes')::float8/nullif((i->>'hotBytes')::float8,0),0) AS hot,
                f.effective->>'uploads'='true' AS uploads
            FROM fresh f JOIN manifests m ON m.image=coalesce($12,f.base_image)
            LEFT JOIN LATERAL jsonb_array_elements(f.stats->'images') i
                ON i->>'scope'=m.scope AND i->>'image'=m.image
            CROSS JOIN LATERAL (
                SELECT sum((pack->>'bytes')::float8) AS cached
                FROM jsonb_array_elements(f.stats->'packs') pack
                WHERE pack->>'scope'=m.scope AND m.packs ? (pack->>'id')
            ) shared
        )
        SELECT n.id {eligible}
        AND ($15::text IS NULL OR n.image=$15 OR (n.health->'placement'->'images') ? $15
            OR (n.health->'placement'->'privateImages') ? ($13||'/'||$15))
        AND ($11::text[] IS NULL OR n.id=ANY($11))
        ORDER BY CASE n.health#>>'{{memoryPressure,stage}}'
            WHEN 'normal' THEN 0 WHEN 'reclaim' THEN 2 ELSE 1 END,
            hashtextextended($7::text||n.pool||coalesce(n.health#>>'{{placement,profile,region}}',''),coalesce((n.limits->>'shard')::bigint,0)) DESC,
            EXISTS(SELECT 1 FROM image_cache_entries e JOIN image_cache_rules r ON r.template=e.template
            WHERE e.node=n.id AND e.instance=n.instance AND e.team=$7 AND e.template=$8 AND e.build=$9
            AND e.revision=r.revision AND e.status='ready' AND e.touched>$10) DESC,
            -- 新导入到心跳上报之间有短暂窗口。已有应用视图优先，启动时仍由 Worker 校验授权和签名。
            coalesce((n.health->'placement'->'privateImages') ? $14,false) DESC,
            -- 用缺失比例估算下载成本。热点命中与同区供给只作加分，不能越过准入或跨域相加。
            coalesce((SELECT coalesce(max(
                -- 全量本地副本已经覆盖所有热点，不能让上报过采样的节点重复加分。
                1 - greatest(h.bytes-h.cached,0)/h.bytes
                + 0.25*CASE WHEN h.cached>=h.bytes THEN 1 ELSE least(h.hot,1) END
                + CASE WHEN r.effective->>'p2p'='true' AND h.cached<h.bytes AND EXISTS(
                    SELECT FROM hits peer WHERE peer.pool=h.pool AND peer.zone=h.zone AND peer.node<>h.node
                    AND peer.scope=h.scope AND peer.image=h.image AND peer.uploads AND peer.cached>0)
                    THEN 0.05 ELSE 0 END),0) - 0.1*coalesce((r.stats->>'queue')::float8,0)
                FROM fresh r LEFT JOIN hits h ON h.node=r.node
                WHERE r.node=n.id GROUP BY r.stats->>'queue'),0) DESC,
            -- 同工作区同版本运行实例通常已触碰解释器和依赖的只读页。亲和只排序，不替代带锁准入。
            EXISTS(SELECT 1 FROM sessions s WHERE s.node=n.id AND s.active AND s.team=$7
                AND s.template=$8 AND s.doc->'cfg'->>'build'=$9 AND s.doc->'cfg'->>'image'=coalesce($12,n.image)) DESC,
            coalesce(n.image=$12 OR (n.health->'placement'->'images') ? $12
                OR (n.health->'placement'->'privateImages') ? ($13||'/'||$12),false) DESC,
            CASE WHEN n.health#>>'{{memoryPressure,stage}}'='reclaim' THEN 0
                ELSE (SELECT count(*) FROM sessions s WHERE s.node=n.id AND s.active) END DESC,n.id"
    ))
    .bind(now() - 15.)
    .bind(pin)
    .bind(account)
    .bind(pool)
    .bind(now() - 120.)
    .bind(shared)
    .bind(team).bind(request.map(|c|&c.template)).bind(request.map(|c|&c.build)).bind(now()-120.).bind(hints.as_deref()).bind(digest).bind(&scope).bind(app.as_deref()).bind(image_filter)
    .fetch_all(&mut **tx)
    .await?
        };
        // 首轮不等待其他副本正在预留的节点。只对跳过的节点再阻塞重验，避免把瞬时锁竞争误报为售罄。
        let mut pending: std::collections::VecDeque<_> = nodes
            .into_iter()
            .map(|node| (node, pin.is_none()))
            .collect();
        while let Some((node, skip)) = pending.pop_front() {
            // 候选失败时回滚保存点并释放行锁，避免两个分片按相反顺序遍历时互相等待。
            let mut attempt = sqlx::Acquire::begin(&mut *tx).await?;
            let tx = &mut attempt;
            let lock = if skip { "SKIP LOCKED" } else { "" };
            let Some((port,cap,health,pool_id,image,instance,ratios))=sqlx::query_as::<_,(i32,V,V,String,String,String,V)>(
            &format!("SELECT n.port,n.limits,n.health,n.pool,n.image,n.instance,p.overcommit {eligible} FOR UPDATE OF n {lock} FOR SHARE OF p"))
            .bind(now()-15.).bind(&node).bind(account).bind(pool).bind(now()-120.).bind(shared).fetch_optional(&mut **tx).await? else { if skip {pending.push_back((node,false));} continue};
            // 执行能力以节点最近一次心跳为准，连接探测不能替代运行时和镜像就绪检查。
            // 接管只允许使用同一个显式配置的恢复密钥域。
            if recovery.is_some_and(|key| health["recoveryDomain"].as_str() != Some(key)) {
                continue;
            }
            if health["runtimeAvailable"] == false {
                missing_runtime = true;
                continue;
            }
            if !crate::placement::ready(&health) {
                rejection.metric = Some("runtime".into());
                continue;
            }
            if live_request && !accepts_load(&health, change == Change::Migrate, now()) {
                rejection.metric = Some("memoryPressure".into());
                continue;
            }
            // 取锁后另开语句读取已提交的占用。切换窗口内同一目标可能同时有会话和预留，
            // 按 sid 取各项较大值，源端仍计实际占用；过期预留和当前会话不重复计入。
            let (running,c,m,d,held_memory,held_disk,savings):(i64,f64,i64,i64,i64,i64,i64)=sqlx::query_as(
            "WITH held AS (
                SELECT sid,cpu,memory_mb,disk_mb FROM pressure_reservations
                WHERE target=$1 AND sid<>$2 AND expires>extract(epoch FROM statement_timestamp())
            ), occupied AS (
                SELECT id,active,cpu,memory_mb,CASE WHEN active THEN disk_mb ELSE 0 END AS disk_mb
                FROM sessions WHERE node=$1 AND id<>$2 AND state<>'deleted' AND (active OR doc->'cfg' ? 'autoscaling')
            )
            SELECT count(*) FILTER (WHERE s.active OR r.sid IS NOT NULL),
                coalesce(sum(greatest(s.cpu,r.cpu)),0),
                coalesce(sum(greatest(s.memory_mb,r.memory_mb)),0)::bigint,
                coalesce(sum(greatest(s.disk_mb,r.disk_mb)),0)::bigint,
                coalesce(sum(r.memory_mb),0)::bigint,coalesce(sum(r.disk_mb),0)::bigint,
                coalesce(sum(greatest($3::bigint-s.memory_mb-s.disk_mb,0)) FILTER(WHERE s.active AND r.sid IS NULL),0)::bigint
            FROM occupied s FULL JOIN held r ON r.sid=s.id")
            .bind(&node).bind(sid).bind(PAYLOAD_MB).fetch_one(&mut **tx).await?;
            let memory = held_memory + memory_growth;
            if memory > 0 && available_memory(&health) < memory as u64 * MIB {
                rejection.metric = Some("memoryMB".into());
                continue;
            }
            let free = health["storageFree"].as_u64().unwrap_or_default();
            if live_request && running as f64 >= allowed(&cap, "active") {
                rejection.metric = Some("active".into());
                continue;
            }
            // 真实存储余量不按超卖比放大，磁盘扩容也须保留每个在运行实例的恢复空间。
            let disk = held_disk + disk_growth;
            let budget = snapshot_budget(running as u64, savings as u64) + MIN_FREE;
            let local_work =
                !request.is_some_and(|cfg| cfg.mounts.iter().any(|m| m.path == "/home/user"));
            let xfs_free = health["xfsFree"].as_u64().unwrap_or(free);
            if disk > 0
                && (free < budget + disk as u64 * MIB
                    || (local_work && xfs_free < disk as u64 * MIB))
            {
                rejection.metric = Some("storageFree".into());
                continue;
            }
            // 预留比例应用于超卖后的额度，真实资源下界和租户配额始终独立执行。
            let cap = crate::pools::effective_limits(&cap, &adaptive_node(&ratios, &health));
            let factor = if change == Change::Create {
                (100. - allowed(&cap, "reservePercent")) / 100.
            } else {
                1.
            };
            if let Some((key, _, _)) = [
                ("cpuCount", c, node_shape.cpu),
                ("memoryMB", m as f64, node_shape.memory as f64),
                ("diskSizeMB", d as f64, node_shape.disk as f64),
            ]
            .iter()
            .find(|(key, used, add)| {
                (if live_request { *used } else { 0. }) + *add > allowed(&cap, key) * factor
            }) {
                rejection.metric = Some((*key).into());
                continue;
            }
            // 配置缺失时在提交准入与实例之前拒绝，避免生成没有可达执行进程的首单或预热领取。
            let worker = Endpoint::registered(&node, port, instance)?;
            if growth > 0. && recovery.is_none() {
                sqlx::query("INSERT INTO admissions(account,team,ts,cores,resize_sid) VALUES($1,$2,extract(epoch FROM clock_timestamp()),$3,$4)")
                .bind(account)
                .bind(team)
                .bind(growth)
                .bind((change == Change::Live).then_some(sid))
                .execute(&mut **tx)
                .await?;
            }
            attempt.commit().await?;
            return Ok(Allocation {
                node,
                worker,
                pool: pool_id,
                image,
            });
        }
        // 索引可能遗漏刚注册、迁池或刚恢复的节点，拒绝前无提示重查一次。
        if hints.take().is_none() {
            break;
        }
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
    if cfg.autoscaling.is_some() && (cfg.trial || cfg.source.is_some()) {
        return Err(Fault::bad("仅新建普通沙箱支持自动伸缩"));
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
    // 复核当前工作区授权。签名应用制品不要求发布机承担执行任务。
    crate::oci::authorize(&mut tx, &u.team, &cfg, &body["expectedArtifactDigest"]).await?;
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
    // 快照本体仍固定在原节点。它引用的卷在调度事务里按各自的存储类型重新校验。
    let mut pin = None;
    let mut branch_point = V::Null;
    if let Some(src) = &cfg.source {
        let obj: V = sqlx::query_scalar(
            "SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='snapshot' FOR SHARE",
        )
        .bind(&u.team)
        .bind(src)
        .fetch_one(&mut *tx)
        .await?;
        if obj["status"] != "ready" {
            return Err(Fault::conflict("快照尚未就绪"));
        }
        if obj["expiresAt"].as_f64().unwrap_or(0.) <= now() {
            return Err(Fault::conflict("快照已过期"));
        }
        // 与快照共享锁和实例写入同事务，回收快照后仍可追溯分叉来源。
        branch_point = json!({"source":obj["source"],"created":obj["createdAt"]});
        pin = obj["node"].as_str().map(str::to_owned);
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
        crate::placement::cached(&mut tx, &alloc.node, &u.team, &cfg.image).await?;
    }
    let shape = cfg.reserved_shape();
    let mut s = Session::new(u, alloc.node, cfg);
    s.branch_point = branch_point;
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
    if let Some(bounds) = s.cfg.autoscaling {
        // 本机控制器只在创建时已预留的上下限内调整，手动变配由 Worker 入口拒绝。
        let local = mode == Change::Live
            && target.max(bounds.min) == target
            && target.max(bounds.max) == bounds.max;
        if mode != Change::Wake && !local {
            return Err(Fault::conflict("自动伸缩实例不支持手动变配"));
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
            (mode == Change::Wake && !s.cfg.mounts.is_empty()).then_some(&s.cfg),
        )
        .await?;
        if mode == Change::Wake && !crate::builds::image::remote() {
            crate::placement::cached(&mut tx, &s.node, &s.team, &s.cfg.image).await?;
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
        Change::Create | Change::Claim | Change::Migrate => unreachable!(),
    };
    Store::transition(&mut tx, s, state, event, rid, 0).await?;
    tx.commit().await?;
    Ok(())
}

// 离线接管与维护迁移均通过正常的 Wake 事务重新准入。
pub async fn takeover(st: &Store, job: &crate::worker::Job, old: &str) -> Result<Endpoint> {
    relocate(st, job, old, None, false).await
}

pub async fn relocate(
    st: &Store,
    job: &crate::worker::Job,
    old: &str,
    drain: Option<(i64, i64)>,
    lost: bool,
) -> Result<Endpoint> {
    let offline = || Fault::worker("执行节点已失联，等待原节点恢复");
    let mut s = st.get(&job.team, &job.sid).await?;
    let prior = s.state.clone();
    if lost {
        if s.state != "running" || s.deadline <= now() || s.light_sleep || s.inflight {
            return Err(offline());
        }
        let at = s.points.iter().find(|p| p.selected).ok_or_else(offline)?.at;
        s.select_point(at)?;
        s.expires = now() + s.cfg.retention as f64;
    }
    if s.node != old
        || (!lost && s.state != "paused")
        || s.inflight
        || s.expires <= now()
        || !s.portable()
        || (job.op == "call"
            && (!s.cfg.auto_wake
                || s.disk_paused
                || job.args["_runningOnly"] == true
                || job.args.get("_fileLink").is_some()))
        || !s.checkpoint_hashes["manifest"].is_string()
        || !s.checkpoint_hashes["work.enc"].is_string()
        || (!s.disk_paused && !s.checkpoint_hashes["memory.enc"].is_string())
    {
        return Err(offline());
    }
    let key = s.checkpoint_hashes["recoveryDomain"]
        .as_str()
        .filter(|k| !k.is_empty())
        .ok_or_else(offline)?;
    let mut tx = st.db.begin().await?;
    // 心跳超时可能只是进程暂停。必须取得同一任期锁，阻止原 Worker 重注册并发恢复。
    if let Some((node_rev, session_rev)) = drain {
        // 排空只允许迁移本批次刚刚暂停的版本，节点取消排空或用户已唤醒则拒绝。
        if session_rev != s.revision
            || !sqlx::query_scalar::<_, bool>(
                "SELECT mode='draining' AND revision=$2 FROM nodes WHERE id=$1 FOR SHARE",
            )
            .bind(old)
            .bind(node_rev)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(offline());
        }
    } else {
        let fenced: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
                .bind(st.key(old))
                .fetch_one(&mut *tx)
                .await?;
        if !fenced || sqlx::query_scalar::<_,bool>("SELECT heartbeat>$2 AND heartbeat>=extract(epoch FROM pg_postmaster_start_time()) FROM nodes WHERE id=$1")
        .bind(old).bind(now()-15.).fetch_one(&mut *tx).await? {
        return Err(offline());
    }
    }
    let alloc = select(
        &mut tx,
        (&s.account, &s.team),
        s.cfg.reserved_shape(),
        Change::Wake,
        &s.id,
        None,
        s.cfg.pool.as_deref(),
        Some(&s.cfg),
        Some(key),
    )
    .await?;
    // 路由列和文档同事务切换，旧任期迟到的写入由 transition 的 revision 校验拒绝。
    let moved=sqlx::query("UPDATE sessions SET node=$1 WHERE id=$2 AND team=$3 AND node=$4 AND revision=$5 AND state=$6 AND active=$7")
        .bind(&alloc.node).bind(&s.id).bind(&s.team).bind(old).bind(s.revision).bind(prior).bind(lost).execute(&mut *tx).await?;
    if moved.rows_affected() != 1 {
        return Err(Fault::conflict("会话版本变化，请刷新"));
    }
    s.node = alloc.node;
    Store::transition(
        &mut tx,
        &mut s,
        "paused",
        if lost {
            "worker_loss_restore"
        } else if drain.is_some() {
            "drain_migrate"
        } else {
            "checkpoint_takeover"
        },
        &job.rid,
        0,
    )
    .await?;
    tx.commit().await?;
    Ok(alloc.worker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_retains_parallel_peak_and_each_sealed_copy() {
        assert_eq!(snapshot_budget(0, 0), 0);
        assert_eq!(snapshot_budget(16, 16 * 128), MIN_FREE * 16);
        // 128 MiB 内存、32 MiB 工作盘和 96 MiB 元数据；另留 16 路捕获窗口。
        assert_eq!(
            snapshot_budget(200, 200 * 128),
            (200 * 256 + 16 * 384) * MIB
        );
        assert_eq!(
            snapshot_budget(201, 200 * 128),
            (200 * 256 + 17 * 384) * MIB
        );
        assert_eq!(snapshot_budget(200, 0), 200 * MIN_FREE);
    }
}
