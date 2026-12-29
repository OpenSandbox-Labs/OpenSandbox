//! 单次交付的空白 gVisor 实例。模板代码只在领取后执行，预热阶段没有客户环境、卷、访问令牌或快照。
use crate::{
    catalog,
    gateway::Call,
    model::*,
    scheduler::{self, Change, Created},
    store::{Store, Tx, audit_tx},
    worker::Job,
};
use serde_json::{Value as V, json};

pub async fn manage(c: &Call, uid: &str) -> Result<V> {
    let st = &c.st;
    let user = &c.user;
    if c.method == "GET" {
        return status(st, &user.team, uid).await;
    }
    if !user.owner() {
        return Err(Fault::denied());
    }
    manage_body(c, uid, c.body()?, c.method == "POST").await
}

// 控制台写入仍要求所有者；导入任务只在重新核对发起者和固定构建版本后调用。
pub(crate) async fn manage_body(c: &Call, uid: &str, b: V, enabled: bool) -> Result<V> {
    let st = &c.st;
    let user = &c.user;
    if enabled {
        crate::placement::check(st, user, &b).await?;
    }
    let mut tx = st.db.begin().await?;
    let mut row: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE team=$1 AND kind='template' AND id=$2 FOR UPDATE",
    )
    .bind(&user.team)
    .bind(uid)
    .fetch_one(&mut *tx)
    .await?;
    if row["status"] != "ready" {
        return Err(Fault::conflict("模板尚未就绪"));
    }
    if let Some(expected) = b.get("expectedBuild")
        && expected != &row["build"]
    {
        return Err(Fault::conflict("模板已更新，请刷新后重试"));
    }
    let target = if enabled {
        if !row["artifact"].is_null() {
            return Err(Fault::bad("含应用制品的模板只支持按需启动"));
        }
        if row["_env"].as_object().is_some_and(|v| !v.is_empty())
            || row["volumeMounts"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        {
            return Err(Fault::bad("含环境变量或挂载卷的模板只能按需启动"));
        }
        let max = int(&b["maxIdle"], 1, 1, 2)?;
        let min = int(&b["minIdle"], 1, 0, max)?;
        let ttl = int(&b["ttlSeconds"], 300, 2, 3600)?;
        let pool = b["poolID"].as_str().filter(|s| !s.is_empty());
        row["prewarm"] = json!({"id":id("warm"),"build":row["build"],"minIdle":min,"maxIdle":max,"ttlSeconds":ttl,"poolID":pool});
        if let Some(policy) = b.get("autoscaling") {
            Autoscaling::parse(policy, Shape::default().patch(&row)?)?;
            row["prewarm"]["autoscaling"] = policy.clone();
        }
        if b.get("predictionPeriodSeconds").is_some() && !b["demandWindowSeconds"].is_number() {
            return Err(Fault::bad("周期预测需要指定需求窗口"));
        }
        if b.get("historyWindows").is_some() && !b["demandWindowSeconds"].is_number() {
            return Err(Fault::bad("历史需求预测需要指定需求窗口"));
        }
        if let Some(window) = b.get("demandWindowSeconds") {
            let window = int(window, 60, 10, 600)?;
            row["prewarm"]["demandWindowSeconds"] = json!(window);
            if let Some(history) = b.get("historyWindows") {
                row["prewarm"]["historyWindows"] = json!(int(history, -1, 3, 12)?);
            }
            if let Some(period) = b.get("predictionPeriodSeconds") {
                // 历史预测窗口与最近一次创建窗口不能重叠。
                row["prewarm"]["predictionPeriodSeconds"] =
                    json!(int(period, -1, window * 2, 86400)?);
            }
            row["prewarm"]["replicas"] = json!(min);
            min
        } else {
            max
        }
    } else {
        row.as_object_mut().unwrap().remove("prewarm");
        0
    };
    sqlx::query("UPDATE objects SET data=$1 WHERE team=$2 AND id=$3")
        .bind(&row)
        .bind(&user.team)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    audit_tx(
        &mut tx,
        user,
        if enabled {
            "template.prewarm"
        } else {
            "template.prewarm.stop"
        },
        uid,
        row["build"].as_str().unwrap_or(""),
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    reclaim(st, Some(uid), None).await?;
    if enabled && let Err(err) = fill(st, &row, target, &c.rid).await {
        // 首次申请未完成不留下持续扣额的规则。并发更新后的新规则不受旧请求失败影响。
        sqlx::query("UPDATE objects SET data=data-'prewarm' WHERE team=$1 AND id=$2 AND data->'prewarm'->>'id'=$3")
            .bind(&user.team).bind(uid).bind(row["prewarm"]["id"].as_str()).execute(&st.db).await?;
        reclaim(st, Some(uid), None).await?;
        return Err(err);
    }
    status(st, &user.team, uid).await
}

// 领取与缩池共用模板锁。只让多出的空位退出匹配集合，实际销毁在事务外由原 Worker 完成。
// 已领取实例会清空 cfg.warm，旧的清理请求无法再匹配；启动中实例就绪后由下一轮收敛。
async fn trim(tx: &mut Tx<'_>, team: &str, uid: &str, rule: &V) -> Result<()> {
    let Some(target) = rule["replicas"].as_i64() else {
        return Ok(());
    };
    sqlx::query(
        "WITH excess AS (
        SELECT id FROM sessions
        WHERE team=$1 AND template=$2 AND state='warm' AND doc->'cfg'->>'warm'=$3
        ORDER BY changed,id OFFSET $4 FOR UPDATE
    ) UPDATE sessions s SET doc=jsonb_set(s.doc,'{cfg,warm}',to_jsonb($5::text))
        FROM excess WHERE s.id=excess.id",
    )
    .bind(team)
    .bind(uid)
    .bind(rule["id"].as_str())
    .bind(target)
    .bind(id("retiring"))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn scale(c: &Call, uid: &str) -> Result<V> {
    let u = &c.user;
    if !u.owner() {
        return Err(Fault::denied());
    }
    let b = c.body()?;
    let mut tx = c.st.db.begin().await?;
    let mut row: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE team=$1 AND kind='template' AND id=$2 FOR UPDATE",
    )
    .bind(&u.team)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Fault::absent)?;
    let rule = &mut row["prewarm"];
    let revision = rule["revision"].as_i64().unwrap_or(0);
    if !rule["id"].is_string()
        || b["expectedRule"] != rule["id"]
        || b["expectedRevision"] != revision
    {
        return Err(Fault::conflict("预热规则已变化，请刷新后重试"));
    }
    let target = int(&b["replicas"], -1, 0, rule["maxIdle"].as_i64().unwrap_or(0))?;
    if rule["replicas"] != target || rule.get("demandWindowSeconds").is_some() {
        // 人工指定目标后停止自动补池，避免下一轮覆盖值班人员的决定。
        rule.as_object_mut().unwrap().remove("demandWindowSeconds");
        rule.as_object_mut().unwrap().remove("historyWindows");
        rule.as_object_mut()
            .unwrap()
            .remove("predictionPeriodSeconds");
        rule["replicas"] = json!(target);
        rule["revision"] = json!(revision + 1);
        rule["lastError"] = V::Null;
        trim(&mut tx, &u.team, uid, rule).await?;
        sqlx::query("UPDATE objects SET data=$1 WHERE team=$2 AND id=$3")
            .bind(&row)
            .bind(&u.team)
            .bind(uid)
            .execute(&mut *tx)
            .await?;
        audit_tx(
            &mut tx,
            u,
            "template.prewarm.scale",
            uid,
            &format!("replicas={target}"),
            &c.rid,
        )
        .await?;
    }
    tx.commit().await?;
    status(&c.st, &u.team, uid).await
}

async fn status(st: &Store, team: &str, uid: &str) -> Result<V> {
    let item = st.item(team, "template", uid).await?;
    let rule = &item["prewarm"];
    let mut out: V = sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'idle', count(*) FILTER(WHERE state='warm' AND (doc->>'deadline')::float8>$4),
        'starting',count(*) FILTER(WHERE state='starting'),
        'expiresAt',min((doc->>'deadline')::float8) FILTER(WHERE state='warm')) FROM sessions
        WHERE team=$1 AND template=$2 AND doc->'cfg'->>'warm'=$3",
    )
    .bind(team)
    .bind(uid)
    .bind(rule["id"].as_str())
    .bind(now())
    .fetch_one(&st.db)
    .await?;
    // 只统计该工作区、当前版本的真实交付，构建、补充与用户快照耗时不能混入冷热样本。
    out["latencies"]=json!(sqlx::query_scalar::<_,V>("SELECT jsonb_build_object('layer',doc->'startup'->>'layer',
        'count',count(*),'averageMs',round(avg((doc->'startup'->>'workerMs')::numeric),1)) FROM sessions
        WHERE team=$1 AND template=$2 AND doc->'cfg'->>'build'=$3 AND doc->'cfg'->>'warm' IS NULL
        AND doc->'cfg'->>'trial'='false' AND doc->'startup' ? 'workerMs'
        AND doc->'startup'->>'layer' IN ('warm','image') GROUP BY doc->'startup'->>'layer' ORDER BY 1")
        .bind(team).bind(uid).bind(item["build"].as_str()).fetch_all(&st.db).await?);
    out["rule"] = rule.clone();
    out["hits"] = json!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM events WHERE team=$1 AND template=$2 AND action='prewarm_hit'"
        )
        .bind(team)
        .bind(uid)
        .fetch_one(&st.db)
        .await?
    );
    Ok(out)
}

// 限制同一规则跨 Worker 的补充并发。规则行锁只覆盖调度事务，启动时不持锁。
pub async fn room(tx: &mut Tx<'_>, u: &User, cfg: &Config, target: i64) -> Result<()> {
    let rule: V = sqlx::query_scalar(
        "SELECT data->'prewarm' FROM objects WHERE team=$1 AND id=$2 AND kind='template'
        AND data->>'status'='ready' AND data->>'build'=$3 AND data->'prewarm'->>'id'=$4 FOR UPDATE",
    )
    .bind(&u.team)
    .bind(&cfg.template)
    .bind(&cfg.build)
    .bind(&cfg.warm)
    .fetch_one(&mut **tx)
    .await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions WHERE team=$1 AND template=$2
        AND state IN ('starting','warm') AND doc->'cfg'->>'warm'=$3",
    )
    .bind(&u.team)
    .bind(&cfg.template)
    .bind(&cfg.warm)
    .fetch_one(&mut **tx)
    .await?;
    if count
        >= target.min(
            rule["replicas"]
                .as_i64()
                .or_else(|| rule["maxIdle"].as_i64())
                .unwrap_or(0),
        )
    {
        return Err(Fault::new(409, "full", "预热空位已补齐"));
    }
    Ok(())
}

async fn fill(st: &Store, row: &V, target: i64, rid: &str) -> Result<()> {
    let rule = &row["prewarm"];
    let u = crate::auth::user(st, row["team"].as_str().unwrap(), "prewarm", "worker").await?;
    let mut args = json!({"templateID":row["id"],"templateVersion":rule["build"],"poolID":rule["poolID"],
        "autoPause":false,"timeout":rule["ttlSeconds"]});
    if let Some(policy) = rule.get("autoscaling") {
        args["autoscaling"] = policy.clone();
    }
    let mut cfg = catalog::resolve(st, &u, &args).await?;
    if !cfg.env.is_empty() || !cfg.mounts.is_empty() || cfg.source.is_some() || cfg.build.is_empty()
    {
        return Err(Fault::denied());
    }
    cfg.warm = Some(rule["id"].as_str().unwrap().into());
    cfg.hooks = Default::default();
    cfg.start.clear();
    cfg.ready.clear();
    // 受 maxIdle 限制，最多两个并发启动。等待全部结束再处理失败，避免回滚漏掉仍在启动的槽位。
    let body = json!({"fillTo":target});
    let launches = (0..target).map(|_| catalog::launch(st, &u, cfg.clone(), None, &body, rid));
    for result in futures_util::future::join_all(launches).await {
        if let Err(e) = result
            && e.reason != "full"
        {
            return Err(e);
        }
    }
    Ok(())
}

// 领取与幂等键写入处于同一事务。SKIP LOCKED 保证两台 API 不会同时取走同一空位。
pub async fn take(
    tx: &mut Tx<'_>,
    u: &User,
    cfg: &Config,
    key: Option<&str>,
    fingerprint: &str,
    rid: &str,
) -> Result<Option<Created>> {
    if cfg.trial
        || cfg.build.is_empty()
        || !cfg.env.is_empty()
        || !cfg.mounts.is_empty()
        || cfg.source.is_some()
    {
        return Ok(None);
    }
    // 在锁定空位时核对实际预留列，弹性实例按上限匹配，领取无需另查资源差额。
    let held = cfg.reserved_shape();
    let doc:Option<V>=sqlx::query_scalar("SELECT s.doc FROM sessions s JOIN objects o ON o.id=s.template AND o.team=s.team
        WHERE s.team=$1 AND s.account=$2 AND s.template=$3 AND s.state='warm' AND s.doc->'cfg'->>'build'=$4
        AND s.doc->'cfg'->>'warm'=o.data->'prewarm'->>'id' AND o.data->>'build'=$4
        AND COALESCE((o.data->'prewarm'->>'replicas')::int,1)>0 AND o.data->>'status'='ready' AND (s.doc->>'deadline')::float8>$5
        AND s.doc->'cfg'->'shape'=$6 AND s.doc->'cfg'->'network'=$7
        AND s.doc->'cfg'->>'image'=$8 AND ($9::text IS NULL OR s.doc->'cfg'->>'pool'=$9)
        AND s.doc->'cfg'->>'edition'=$10 AND s.doc->'cfg'->'autoscaling' IS NOT DISTINCT FROM $11::jsonb
        AND s.active AND s.cpu=$12 AND s.memory_mb=$13 AND s.disk_mb=$14
        ORDER BY s.changed LIMIT 1 FOR SHARE OF o SKIP LOCKED FOR UPDATE OF s SKIP LOCKED")
        .bind(&u.team).bind(&u.account).bind(&cfg.template).bind(&cfg.build).bind(now()).bind(cfg.shape.value())
        .bind(&cfg.network).bind(&cfg.image).bind(&cfg.pool).bind(&cfg.edition)
        .bind(cfg.autoscaling.map(|policy| json!(policy)))
        .bind(held.cpu).bind(held.memory).bind(held.disk).fetch_optional(&mut **tx).await?;
    let Some(doc) = doc else { return Ok(None) };
    let mut s: Session = serde_json::from_value(doc)?;
    // 按原节点和资源池复核准入。槽位已扣过资源和创建速率，不重复扣额。
    let alloc = match scheduler::reserve(
        tx,
        (&u.account, &u.team),
        held,
        Change::Claim,
        &s.id,
        Some(&s.node),
        s.cfg.pool.as_deref(),
        None,
    )
    .await
    {
        // 旧空位所在节点可能正在排空，不能让它挡住同池其他节点或其他获准资源池的正常创建。
        Err(e) if e.reason == "capacity" => return Ok(None),
        result => result?,
    };
    if s.deadline <= now() {
        return Ok(None);
    }
    s.cfg = cfg.clone();
    s.cfg.pool = Some(alloc.pool);
    s.startup = json!({"layer":"warm","preparedAt":s.last,"seed":s.startup["seed"],"prewarmMs":s.startup["workerMs"]});
    s.created = now();
    s.deadline = 0.;
    Store::transition(tx, &mut s, "starting", "prewarm_hit", rid, 0).await?;
    sqlx::query("UPDATE sessions SET created=$1,idem=$2,fingerprint=$3 WHERE id=$4")
        .bind(s.created)
        .bind(key)
        .bind(fingerprint)
        .bind(&s.id)
        .execute(&mut **tx)
        .await?;
    Ok(Some(Created::New(Box::new(s), alloc.worker)))
}

pub async fn reclaim(st: &Store, template: Option<&str>, node: Option<&str>) -> Result<()> {
    let stale:Vec<(String,String)>=sqlx::query_as("SELECT s.team,s.id FROM sessions s WHERE s.state='warm'
        AND ($1::text IS NULL OR s.template=$1) AND ($2::text IS NULL OR s.node=$2)
        AND NOT EXISTS(SELECT 1 FROM objects o JOIN teams t ON t.id=o.team JOIN accounts a ON a.id=t.account
            WHERE o.id=s.template AND o.team=s.team AND o.data->'prewarm'->>'id'=s.doc->'cfg'->>'warm'
            AND t.enabled AND a.enabled AND NOT a.blocked)")
        .bind(template).bind(node).fetch_all(&st.db).await?;
    for (team, sid) in stale {
        let _ = Job::new(&team, &sid, "discard_warm", V::Null, "prewarm")
            .route(st)
            .await;
    }
    Ok(())
}

pub async fn maintain(st: &Store) -> Result<()> {
    // 只让当前租约持有者按新鲜观测回收本机空位。与领取竞争同一行锁，
    // 先退出匹配集合，再交给常规回收流程；已被领取和启动中的会话不受影响。
    sqlx::query(
        "WITH excess AS (
            SELECT s.id FROM sessions s JOIN nodes n ON n.id=s.node JOIN pools p ON p.id=n.pool
            WHERE n.id=$1 AND n.instance=$2 AND n.heartbeat>$3::float8-15
              AND coalesce(p.pressure_policy->>'mode','auto')='auto'
              AND n.health#>>'{memoryPressure,stage}' IN ('stop','migrate','pause','emergency')
              AND (n.health#>>'{memoryPressure,observedAt}')::float8 BETWEEN $3-15 AND $3+2
              AND s.state='warm' AND s.doc->'cfg'->>'warm' LIKE 'warm-%'
            FOR UPDATE OF s SKIP LOCKED
        ) UPDATE sessions s SET doc=jsonb_set(s.doc,'{cfg,warm}',to_jsonb($4::text))
            FROM excess WHERE s.id=excess.id",
    )
    .bind(&st.node)
    .bind(&st.instance)
    .bind(now())
    .bind(id("pressure"))
    .execute(&st.db)
    .await?;
    // 按本版本窗口内真实创建数估计空闲需求。排除构建与补池自身，避免正反馈。
    // k=0 响应近期峰值，k<0 以此前连续窗口的下中位数跨过短暂空档，低谷占多数后自然缩池。
    // k>0 仍独立预测前三周期同一时段的需求，空窗口也计入中位数。
    // 仅锁需要变化的规则，多个 Worker 共享同一目标和修订号。
    sqlx::query("WITH changes AS (
        SELECT o.team,o.id,goal.n FROM objects o
        CROSS JOIN LATERAL (SELECT o.data->'prewarm' AS r) p
        CROSS JOIN LATERAL (SELECT (r->>'demandWindowSeconds')::int AS span,
            coalesce((r->>'historyWindows')::int,0) AS history,
            (r->>'predictionPeriodSeconds')::int AS period) settings
        CROSS JOIN LATERAL (
            SELECT greatest((r->>'minIdle')::int, max(n) FILTER (WHERE k=0),
                percentile_disc(0.5) WITHIN GROUP (ORDER BY n) FILTER (WHERE k<0),
                percentile_disc(0.5) WITHIN GROUP (ORDER BY n) FILTER (WHERE k>0)) AS n
            FROM generate_series(-history,CASE WHEN period IS NULL THEN 0 ELSE 3 END) AS cycles(k)
            CROSS JOIN LATERAL (SELECT $1::float8 - CASE WHEN k<=0 THEN (1-k)*span ELSE k*period END AS lo) bounds
            CROSS JOIN LATERAL (
                SELECT count(*) AS n FROM (
                    SELECT 1 FROM sessions s WHERE s.team=o.team AND s.template=o.id
                      AND s.created > lo AND s.created <= lo+span
                      AND s.doc->'cfg'->>'build'=r->>'build'
                      AND s.doc->'cfg'->>'warm' IS NULL AND s.doc->'cfg'->>'trial'='false'
                    LIMIT (r->>'maxIdle')::int
                ) samples
            ) demand
        ) goal
        WHERE o.kind='template' AND r ? 'demandWindowSeconds' AND (r->>'replicas')::int<>goal.n
        LIMIT 32 FOR UPDATE OF o SKIP LOCKED
    ) UPDATE objects o SET data=jsonb_set(o.data,'{prewarm}',(o.data->'prewarm') ||
        jsonb_build_object('replicas',changes.n,'revision',coalesce((o.data->'prewarm'->>'revision')::bigint,0)+1))
        FROM changes WHERE o.team=changes.team AND o.id=changes.id")
        .bind(now()).execute(&st.db).await?;
    // 缩容时可能尚有启动中的实例。按当前版本重查，避免旧的补池任务逆向扩容。
    let mut tx = st.db.begin().await?;
    let excess: Vec<(String, String, V)> = sqlx::query_as(
        "SELECT team,id,data->'prewarm' FROM objects o WHERE kind='template' AND data->'prewarm' ? 'replicas'
        AND (data->'prewarm'->>'replicas')::int < (SELECT count(*) FROM sessions s
          WHERE s.team=o.team AND s.template=o.id AND s.state='warm'
          AND s.doc->'cfg'->>'warm'=o.data->'prewarm'->>'id')
        LIMIT 8 FOR UPDATE SKIP LOCKED",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (team, uid, rule) in excess {
        trim(&mut tx, &team, &uid, &rule).await?;
    }
    tx.commit().await?;
    reclaim(st, None, Some(&st.node)).await?;
    // 处于停调阶段的 Worker 不反复发起补池。健康节点仍可补齐同池目标，
    // 调度器在节点锁内再次核对压力，覆盖其他副本与显式预热请求。
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE id=$1 AND instance=$2
            AND health#>>'{memoryPressure,stage}' IN ('stop','migrate','pause','emergency','unknown'))",
    )
    .bind(&st.node)
    .bind(&st.instance)
    .fetch_one(&st.db)
    .await?;
    if blocked {
        return Ok(());
    }
    let rules:Vec<V>=sqlx::query_scalar("SELECT o.data FROM objects o JOIN teams t ON t.id=o.team JOIN accounts a ON a.id=t.account
        WHERE o.kind='template' AND o.data ? 'prewarm' AND o.data->>'status'='ready' AND t.enabled AND a.enabled AND NOT a.blocked
        AND COALESCE(o.data->'prewarm'->>'replicas',o.data->'prewarm'->>'minIdle')::int>(SELECT count(*) FROM sessions s WHERE s.template=o.id AND s.team=o.team
            AND s.doc->'cfg'->>'warm'=o.data->'prewarm'->>'id' AND s.state IN ('starting','warm'))
        ORDER BY random() LIMIT 8").fetch_all(&st.db).await?;
    for row in rules {
        let db = st.clone();
        tokio::spawn(async move {
            let rule = &row["prewarm"];
            let result = fill(
                &db,
                &row,
                rule["replicas"]
                    .as_i64()
                    .or_else(|| rule["minIdle"].as_i64())
                    .unwrap(),
                "refill",
            )
            .await;
            let reason = result.err().map(|err| err.message);
            if rule["lastError"] != json!(reason) {
                let _ = sqlx::query(
                    "UPDATE objects SET data=jsonb_set(data,'{prewarm,lastError}',$3)
                    WHERE id=$1 AND data->'prewarm'->>'id'=$2 AND data->>'status'='ready' AND data->'prewarm'->>'revision' IS NOT DISTINCT FROM $4",
                )
                .bind(row["id"].as_str())
                .bind(rule["id"].as_str())
                .bind(json!(reason))
                .bind(rule.get("revision").map(|v| v.to_string()))
                .execute(&db.db)
                .await;
            }
        });
    }
    Ok(())
}
