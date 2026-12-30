use crate::{model::*, store::Store, worker::Worker};
use futures_util::{StreamExt, stream};
use serde_json::{Value as V, json};
use std::collections::HashMap;

pub async fn sample(
    st: &Store,
    w: &Worker,
    sessions: &[Session],
    prev: &mut HashMap<String, (f64, Stats)>,
) -> Result<()> {
    let mut next = HashMap::new();
    // 采样有独立上界，避免批量检查占满所有执行槽。用每个读数到达的时间计算 CPU 差值。
    let active: Vec<usize> = (0..sessions.len())
        .filter(|&i| sessions[i].state == "running")
        .collect();
    let reclaim = if active.is_empty() {
        None
    } else {
        w.reclaim_pressure().await
    };
    let mut samples = stream::iter(active)
        .map(|i: usize| async move {
            let s = &sessions[i];
            let sid = s.id.clone();
            let stats = w
                .io(move |e| {
                    let usage = crate::disk::usage(&sid, &e.active_work(&sid)?)?;
                    let private = crate::disk::reclaim::private_bytes(&sid);
                    let sharing = crate::builds::seed::sample(&sid).ok();
                    Ok((usage, private, sharing))
                })
                .await;
            (s, stats, now())
        })
        .buffer_unordered(4);
    while let Some((s, result, ts)) = samples.next().await {
        let Ok((v, private, sharing)) = result else {
            continue;
        };
        let mut row = json!(&v);
        // RSS 是独占副本基线，只记录只读文件的比例分摊差额，不改变 cgroup 计费。
        row["privateBytes"] = json!(private);
        if let Some(view) = sharing {
            row["sharedBytes"] = view["sharedBytes"].clone();
            row["filePssBytes"] = view["pssBytes"].clone();
        }
        if let Some((last, prior)) = prev.get(&s.id) {
            let cores =
                v.cpu_usec.saturating_sub(prior.cpu_usec) as f64 / ((ts - last).max(0.01) * 1e6);
            row["cores"] = json!(cores);
            row["cpuPercent"] = json!(cores * 100. / v.shape.cpu);
            if v.oom > prior.oom {
                incident(
                    st,
                    &s.team,
                    &s.id,
                    "oom",
                    "critical",
                    "cgroup 检测到内存耗尽",
                    "",
                )
                .await?;
            }
        }
        row["memoryPercent"] =
            json!(v.memory_bytes as f64 * 100. / (v.shape.memory as u64 * MIB) as f64);
        row["diskPercent"] = json!(v.disk_bytes as f64 * 100. / (v.shape.disk as u64 * MIB) as f64);
        let near_limit = crate::resize::near_memory_limit(v.memory_bytes, v.shape.memory);
        let can_grow = s
            .cfg
            .autoscaling
            .is_some_and(|b| v.shape.memory < b.max.memory);
        // 有授权余量时先让本机伸缩器执行。连续两次同规格采样仍接近上限，扩容可能受阻。
        if near_limit
            && (!can_grow
                || prev.get(&s.id).is_some_and(|(_, prior)| {
                    prior.shape.memory == v.shape.memory
                        && crate::resize::near_memory_limit(prior.memory_bytes, prior.shape.memory)
                }))
        {
            let action = if can_grow {
                "扩容尚未生效，请检查变配记录"
            } else {
                "已达授权上限，请降低用量或调整规格"
            };
            let msg = format!(
                "沙箱内存使用 {} MiB，硬限制 {} MiB，{action}",
                v.memory_bytes.div_ceil(MIB),
                v.shape.memory
            );
            incident(
                st,
                &s.team,
                &s.id,
                "sandbox_memory_limit",
                "warning",
                &msg,
                "",
            )
            .await?;
        }
        let started = std::time::Instant::now();
        if let Some(urgent) = reclaim
            && !(near_limit && can_grow)
            && (urgent || s.cfg.autoscaling.is_some())
            && v.memory_cache >= 12 * MIB
            && !s.inflight
            && !s.light_sleep
            && ts - s.last >= if urgent { 5. } else { 15. }
            && row["cpuPercent"].as_f64().is_some_and(|cpu| cpu <= 5.)
            && let Ok(Some(net)) = w.reclaim_idle(s, urgent).await
        {
            row["reclaimNetBytes"] = json!(net);
            sqlx::query("INSERT INTO pressure_events(node,ts,sid,action,result,reason,duration_ms,reclaimed_bytes)
                VALUES($1,$2,$3,'reclaim','success',$4,$5,$6)")
                .bind(&st.node).bind(now()).bind(&s.id)
                .bind(if urgent {"host_pressure"} else {"idle_cache"})
                .bind(started.elapsed().as_millis() as i64).bind(net).execute(&st.db).await?;
        }
        sqlx::query("INSERT INTO samples VALUES($1,$2,$3,$4,$5)")
            .bind(ts)
            .bind(&st.node)
            .bind(&s.team)
            .bind(&s.id)
            .bind(&row)
            .execute(&st.db)
            .await?;
        next.insert(s.id.clone(), (ts, v));
    }
    *prev = next;
    Ok(())
}

use crate::gateway::Call;

pub fn window(c: &Call) -> Result<(f64, f64)> {
    let end = c
        .q("end")
        .parse::<f64>()
        .unwrap_or_else(|_| now())
        .min(now() + 60.);
    let range = c.q("range").parse::<f64>().unwrap_or(21600.);
    let start = c.q("start").parse::<f64>().unwrap_or(end - range);
    if !start.is_finite() || !end.is_finite() || start >= end || end - start > 14. * 86400. + 60. {
        return Err(Fault::bad("查询区间应在 14 天以内"));
    }
    Ok((start, end))
}
pub fn team(c: &Call) -> Option<&str> {
    if c.user.admin() {
        if c.q("team").is_empty() {
            None
        } else {
            Some(c.q("team"))
        }
    } else {
        Some(&c.user.team)
    }
}
pub async fn history(c: &Call, kind: &str) -> Result<V> {
    let (start, end) = window(c)?;
    let owner = team(c);
    let kw = c.q("q");
    let limit = c.q("limit").parse::<i64>().unwrap_or(500).clamp(1, 5000);
    let rows:Vec<V>=match kind{
        "events"=>sqlx::query_scalar("SELECT to_jsonb(e)||jsonb_build_object('category',
            CASE WHEN action ~ 'error|failed|unknown|lost|refused|interrupted|rollback' THEN 'error' ELSE 'normal' END)
            FROM events e WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3
            AND ($4='' OR sid=$4 OR rid=$4 OR strpos(sid,$4)>0) AND ($5='' OR template=$5)
            AND ($6='' OR action=ANY(string_to_array($6,','))) AND ($7='' OR
            ($7='error')=(action ~ 'error|failed|unknown|lost|refused|interrupted|rollback'))
            ORDER BY ts DESC,seq DESC LIMIT $8")
            .bind(owner).bind(start).bind(end).bind(kw).bind(c.q("template")).bind(c.q("action")).bind(c.q("category"))
            .bind(limit).fetch_all(&c.st.db).await?,
        "requests"=>sqlx::query_scalar("SELECT CASE WHEN $7 THEN to_jsonb(r)
            ELSE (to_jsonb(r)-'api') #- '{trace,worker}' END FROM requests r WHERE ($1::text IS NULL OR team=$1)
            AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4 OR rid=$4 OR account=$4 OR team=$4 OR actor=$4 OR strpos(route,$4)>0
            OR trace->>'id'=$4 OR ($7 AND (trace->'worker'->>'node'=$4 OR trace->'worker'->>'pool'=$4
            OR trace->'worker'->>'build'=$4 OR team IN (SELECT id FROM teams WHERE name=$4))))
            AND ($5='' OR status::text=$5 OR reason=$5 OR outcome=$5) ORDER BY ts DESC,rid LIMIT $6")
            .bind(owner).bind(start).bind(end).bind(kw).bind(c.q("status")).bind(limit).bind(c.user.admin()).fetch_all(&c.st.db).await?,
        // 平台看不到租户填写的审计正文，租户只能知道平台已接手，不能通过列表或查询条件枚举员工工号。
        "audit"=>sqlx::query_scalar("SELECT CASE WHEN $6 AND team<>'' AND actor NOT LIKE 'operator/%'
            THEN to_jsonb(a)-'detail' WHEN NOT $6 AND actor LIKE 'operator/%'
            THEN jsonb_set(to_jsonb(a),'{actor}',to_jsonb('operator/oncall'::text))
            ELSE to_jsonb(a) END FROM audit a WHERE ($1::text IS NULL OR team=$1)
            AND ts BETWEEN $2 AND $3 AND ($4='' OR target=$4 OR rid=$4 OR team=$4 OR strpos(action,$4)>0
            OR (actor=$4 AND ($6 OR actor NOT LIKE 'operator/%')))
            ORDER BY ts DESC,seq DESC LIMIT $5")
            .bind(owner).bind(start).bind(end).bind(kw).bind(limit).bind(c.user.admin()).fetch_all(&c.st.db).await?,
        "incidents"=>sqlx::query_scalar("SELECT CASE WHEN NOT $7 AND assignee LIKE 'operator/%'
            THEN jsonb_set(to_jsonb(i),'{assignee}',to_jsonb('operator/oncall'::text))
            ELSE to_jsonb(i) END FROM incidents i WHERE ($1::text IS NULL OR team=$1)
            AND (last_at BETWEEN $2 AND $3 OR resolved_at IS NULL) AND ($4='' OR sid=$4 OR rid=$4 OR id=$4 OR strpos(reason,$4)>0)
            AND ($5='' OR state=$5) ORDER BY (resolved_at IS NULL) DESC,last_at DESC LIMIT $6")
            .bind(owner).bind(start).bind(end).bind(kw).bind(c.q("status")).bind(limit).bind(c.user.admin()).fetch_all(&c.st.db).await?,
        _=>return Err(Fault::absent())
    };
    Ok(json!(rows))
}

pub async fn monitor(c: &Call) -> Result<V> {
    let (a, b) = window(c)?;
    let owner = team(c);
    let sid = c.q("sid");
    // 未关联实例的请求无法归属模板，筛选模板时只统计能按实例关联的记录。
    let template = c.q("template");
    let bucket = c
        .q("step")
        .parse::<f64>()
        .unwrap_or(((b - a) / 90.).ceil())
        .clamp(3., 86400.)
        .max((b - a) / 600.);
    let totals:V=sqlx::query_scalar("SELECT jsonb_build_object('requests',count(*),
        'success',count(*) FILTER (WHERE status BETWEEN 200 AND 299),
        'creates',count(*) FILTER (WHERE route='POST /sandboxes'),
        'created',count(*) FILTER (WHERE route='POST /sandboxes' AND status BETWEEN 200 AND 299),
        'createP95',percentile_cont(.95) WITHIN GROUP (ORDER BY ms) FILTER (WHERE route='POST /sandboxes'),
        'errors',count(*) FILTER (WHERE status>=500),'rejected',count(*) FILTER (WHERE status=429),
        'failed',count(*) FILTER (WHERE outcome='failed'),'timeouts',count(*) FILTER (WHERE outcome='timeout'),
        'cancelled',count(*) FILTER (WHERE outcome='cancelled'),'readerTimeouts',count(*) FILTER(WHERE outcome='reader_timeout'),
        'disconnected',count(*) FILTER (WHERE outcome='reader_closed'),'streaming',count(*) FILTER (WHERE outcome='streaming'),
        'inputBytes',sum((trace->>'inputBytes')::bigint),'outputBytes',sum((trace->>'outputBytes')::bigint),
        'clientErrors',count(*) FILTER (WHERE status BETWEEN 400 AND 499 AND status<>429),
        'p50',percentile_cont(.5) WITHIN GROUP (ORDER BY ms),'p95',percentile_cont(.95) WITHIN GROUP (ORDER BY ms))
        FROM requests WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4) AND ($5='' OR sid IN (SELECT id FROM sessions WHERE template=$5))")
        .bind(owner).bind(a).bind(b).bind(sid).bind(template).fetch_one(&c.st.db).await?;
    let statuses: Vec<V> = sqlx::query_scalar("SELECT jsonb_build_object('status',status,'count',count(*),
        'p95',percentile_cont(.95) WITHIN GROUP (ORDER BY ms)) FROM requests
        WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4)
        AND ($5='' OR sid IN (SELECT id FROM sessions WHERE template=$5)) GROUP BY status ORDER BY status")
        .bind(owner).bind(a).bind(b).bind(sid).bind(template).fetch_all(&c.st.db).await?;
    let states:V=sqlx::query_scalar("SELECT jsonb_build_object('total',count(*) FILTER (WHERE state<>'deleted'),
        'running',count(*) FILTER (WHERE state='running'),'deleted',count(*) FILTER (WHERE state='deleted'),
        'active',count(*) FILTER (WHERE active),'paused',count(*) FILTER (WHERE state='paused'),
        'failed',count(*) FILTER (WHERE state='failed'),'transitioning',count(*) FILTER (WHERE active AND state<>'running'),
        'oldest',max($3::float8-changed) FILTER (WHERE active AND state<>'running'),
        'snapshots',coalesce(sum((doc->>'size')::bigint) FILTER (WHERE state='paused'),0))
        FROM sessions WHERE ($1::text IS NULL OR team=$1) AND ($2='' OR id=$2) AND ($4='' OR template=$4)")
        .bind(owner).bind(sid).bind(now()).bind(template).fetch_one(&c.st.db).await?;
    let requests:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('ts',floor(ts/$5)*$5,'count',count(*),
        'successPercent',100.0*count(*) FILTER (WHERE status BETWEEN 200 AND 299)/count(*),
        'qps',count(*)/$5::float8,'errors',count(*) FILTER(WHERE status>=500),'limited',count(*) FILTER(WHERE status=429),
        'p95',percentile_cont(.95) WITHIN GROUP (ORDER BY ms)) FROM requests
        WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4)
        AND ($6='' OR sid IN (SELECT id FROM sessions WHERE template=$6))
        GROUP BY floor(ts/$5) ORDER BY floor(ts/$5)")
        .bind(owner).bind(a).bind(b).bind(sid).bind(bucket).bind(template).fetch_all(&c.st.db).await?;
    let lifecycle:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('action',action,'count',count(*),
        'p50',percentile_cont(.5) WITHIN GROUP (ORDER BY ms),'p95',percentile_cont(.95) WITHIN GROUP (ORDER BY ms))
        FROM events WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4)
        AND ($5='' OR template=$5)
        AND action IN ('create','resume','wake','pause','idle','resize','snapshot','delete','lease_end','expired',
        'start_failed','restore_failed','resize_refused','worker_lost','code','command','spawn','transport_failed')
        GROUP BY action ORDER BY count(*) DESC").bind(owner).bind(a).bind(b).bind(sid).bind(template).fetch_all(&c.st.db).await?;
    // 每个实例先在时间桶内平均，再按 Team 求和，避免采样频率被当成占用量。
    // 直接按原始采样计算利用率，避免桶内平均掩盖尖峰，首次没有 CPU 差值的样本不参与计算。
    let utilization: V = sqlx::query_scalar("SELECT jsonb_build_object(
        'cpu',jsonb_build_array(avg((values_json->>'cpuPercent')::float8),max((values_json->>'cpuPercent')::float8)),
        'memory',jsonb_build_array(avg((values_json->>'memoryPercent')::float8),max((values_json->>'memoryPercent')::float8)),
        'disk',jsonb_build_array(avg((values_json->>'diskPercent')::float8),max((values_json->>'diskPercent')::float8)))
        FROM samples WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4)
        AND ($5='' OR sid IN (SELECT id FROM sessions WHERE template=$5))")
        .bind(owner).bind(a).bind(b).bind(sid).bind(template).fetch_one(&c.st.db).await?;
    let samples:Vec<V>=sqlx::query_scalar("WITH per_instance AS (
        SELECT floor(ts/$5)*$5 bucket,sid,avg((values_json->>'cores')::float8) cores,
        avg((values_json->>'memoryBytes')::float8) memory,avg((values_json->>'diskBytes')::float8) disk,
        avg((values_json->>'cpuCount')::float8) quota_cpu,avg((values_json->>'memoryMB')::float8) quota_memory,
        avg((values_json->>'diskSizeMB')::float8) quota_disk,max((values_json->>'oom')::float8) oom
        FROM samples WHERE ($1::text IS NULL OR team=$1) AND ts BETWEEN $2 AND $3 AND ($4='' OR sid=$4)
        AND ($6='' OR sid IN (SELECT id FROM sessions WHERE template=$6))
        GROUP BY sid,floor(ts/$5))
        SELECT jsonb_build_object('ts',bucket,'cpu',sum(cores),'memory',sum(memory)/1048576,
            'disk',sum(disk)/1048576,'active',count(*),'cpuCount',sum(quota_cpu),'memoryMB',sum(quota_memory),
            'diskSizeMB',sum(quota_disk),'oom',sum(oom)) FROM per_instance GROUP BY bucket ORDER BY bucket")
        .bind(owner).bind(a).bind(b).bind(sid).bind(bucket).bind(template).fetch_all(&c.st.db).await?;
    let closed:V=sqlx::query_scalar("WITH intervals AS(
        SELECT greatest(0::float8,least(until,$3)-greatest(since,$2)) seconds,cpu,memory_mb,disk_mb FROM usage_intervals
        WHERE ($1::text IS NULL OR team=$1) AND since<=$3 AND until>=$2 AND ($4='' OR sid=$4)
        AND ($6='' OR sid IN (SELECT id FROM sessions WHERE template=$6))
        UNION ALL SELECT greatest(0::float8,least($5,$3)-greatest((doc->>'metered')::float8,$2)),(doc#>>'{cfg,shape,cpuCount}')::float8,(doc#>>'{cfg,shape,memoryMB}')::bigint,disk_mb
        FROM sessions WHERE active AND (doc->>'metered')::float8>0 AND ($1::text IS NULL OR team=$1) AND ($4='' OR id=$4) AND ($6='' OR template=$6))
        SELECT jsonb_build_object('seconds',coalesce(sum(seconds),0),'cpuSeconds',coalesce(sum(seconds*cpu),0),
        'memoryGiBSeconds',coalesce(sum(seconds*memory_mb)/1024,0),'diskGiBSeconds',coalesce(sum(seconds*disk_mb)/1024,0))
        FROM intervals").bind(owner).bind(a).bind(b).bind(sid).bind(now()).bind(template).fetch_one(&c.st.db).await?;
    Ok(
        json!({"from":a,"to":b,"step":bucket,"states":states,"totals":totals,"requests":requests,
        "statuses":statuses,"utilization":utilization,"actions":lifecycle,"samples":samples,"usage":closed}),
    )
}

pub async fn rule(c: &Call) -> Result<V> {
    let b = c.body()?;
    let key = label(&b, "metric", 40)?;
    if !matches!(
        key,
        "memoryPercent"
            | "cpuPercent"
            | "diskPercent"
            | "active"
            | "rejections"
            | "errors"
            | "latency"
    ) {
        return Err(Fault::bad("告警指标无效"));
    }
    let value = b["threshold"]
        .as_f64()
        .filter(|v| *v > 0. && *v <= 1e6)
        .ok_or_else(|| Fault::bad("阈值需大于零"))?;
    let title = label(&b, "name", 48)?;
    let mut tx = c.st.db.begin().await?;
    crate::quota::account_lock(&mut tx, &c.user.account, true).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM objects WHERE team=$1 AND kind='rule'")
            .bind(&c.user.team)
            .fetch_one(&mut *tx)
            .await?;
    if count >= 50 {
        return Err(Fault::quota("rule"));
    }
    let uid = id("rule");
    let item = Store::add(
        &mut tx,
        &c.user,
        "rule",
        &uid,
        title,
        json!({"enabled":true,"threshold":value,"metric":key}),
    )
    .await?;
    crate::store::audit_tx(&mut tx, &c.user, "rule.create", &uid, title, &c.rid).await?;
    tx.commit().await?;
    Ok(item)
}
pub async fn evaluate(st: &Store) -> Result<()> {
    let rules: Vec<V> = sqlx::query_scalar(
        "SELECT data FROM objects WHERE kind='rule' AND (data->>'enabled')::boolean",
    )
    .fetch_all(&st.db)
    .await?;
    for r in rules {
        let metric = r["metric"].as_str().unwrap_or("");
        let team = r["team"].as_str().unwrap_or("");
        let rule_id = r["id"].as_str().unwrap();
        let value=match metric{
            "active"=>sqlx::query_scalar::<_,f64>("SELECT count(*)::float8 FROM sessions WHERE team=$1 AND active")
                .bind(team).fetch_one(&st.db).await?,
            "errors"|"rejections"|"latency"=>sqlx::query_scalar::<_,f64>("SELECT CASE WHEN $2='errors'
                THEN count(*) FILTER(WHERE status>=500)::float8 WHEN $2='rejections' THEN count(*) FILTER(WHERE status=429)::float8
                ELSE coalesce(percentile_cont(.95) WITHIN GROUP(ORDER BY ms),0) END FROM requests WHERE team=$1 AND ts>$3")
                .bind(team).bind(metric).bind(now()-60.).fetch_one(&st.db).await?,
            _=>{
                // 有实例却缺少采样时保留当前告警，仅在全部归零或完整有效的采样恢复后关闭。
                let (active,sampled,max):(i64,i64,Option<f64>)=sqlx::query_as(
                    "SELECT count(DISTINCT s.id),count(DISTINCT s.id) FILTER(WHERE a.values_json->>$1 IS NOT NULL),
                     max((a.values_json->>$1)::float8) FROM sessions s LEFT JOIN samples a ON s.id=a.sid AND a.ts>$3
                     WHERE s.team=$2 AND s.active").bind(metric).bind(team).bind(now()-10.).fetch_one(&st.db).await?;
                if sampled<active && max.unwrap_or(0.)<r["threshold"].as_f64().unwrap_or_default(){continue}
                max.unwrap_or(0.)
            }
        };
        if value >= r["threshold"].as_f64().unwrap_or(f64::INFINITY) {
            let txt = format!(
                "{} · {value:.1} ≥ {}",
                r["name"].as_str().unwrap_or(metric),
                r["threshold"]
            );
            incident(st, team, "", rule_id, "warning", &txt, "").await?;
        } else {
            sqlx::query("UPDATE incidents SET state='resolved',resolved_at=$2 WHERE reason=$1 AND resolved_at IS NULL")
                .bind(rule_id).bind(now()).execute(&st.db).await?;
        }
    }
    // 仅凭告警后的最新实测回落或实例停止运行关闭预警，采样中断不能当成恢复。
    sqlx::query(
        "UPDATE incidents i SET state='resolved',resolved_at=$1
        WHERE i.reason='sandbox_memory_limit' AND i.resolved_at IS NULL AND (
        EXISTS (SELECT 1 FROM sessions s WHERE s.id=i.sid AND s.team=i.team AND NOT s.active)
        OR (SELECT (a.values_json->>'memoryPercent')::float8 FROM samples a
            WHERE a.sid=i.sid AND a.team=i.team AND a.ts>i.last_at ORDER BY a.ts DESC LIMIT 1)<80)",
    )
    .bind(now())
    .execute(&st.db)
    .await?;
    // 只按同一节点的、比告警更新的正常观测解除压力告警，失联不算恢复。
    sqlx::query(
        "UPDATE incidents i SET state='resolved',resolved_at=$1 FROM nodes n
       WHERE i.team='' AND i.sid=n.id AND i.reason='node_memory_pressure' AND i.resolved_at IS NULL
       AND n.heartbeat>$1-15 AND n.health#>>'{memoryPressure,stage}'='normal'
       AND (n.health#>>'{memoryPressure,observedAt}')::float8>greatest(i.last_at,$1-15)",
    )
    .bind(now())
    .execute(&st.db)
    .await?;
    // Redis 或节点故障会停止产生采样，不能仅凭“没有新告警”宣告恢复。
    sqlx::query("UPDATE incidents i SET state='resolved',resolved_at=$1 WHERE resolved_at IS NULL AND
        reason IN ('quota','team_quota','queue','capacity','deadline','runtime') AND EXISTS(SELECT 1 FROM requests r
        WHERE i.team=r.team AND (i.sid='' OR i.sid=r.sid) AND r.ts>i.last_at AND r.status BETWEEN 200 AND 299
        AND r.outcome='success' AND r.route=(SELECT route FROM requests WHERE rid=i.rid))").bind(now()).execute(&st.db).await?;
    Ok(())
}
pub async fn acknowledge(c: &Call, uid: &str) -> Result<V> {
    let b = c.body()?;
    let op = label(&b, "action", 20)?;
    let reason = if c.user.admin() {
        c.user.operator()?;
        label(&b, "reason", 300)?
    } else {
        ""
    };
    let mut tx = c.st.db.begin().await?;
    let (state, assignee, revision): (String, Option<String>, i64) = sqlx::query_as(
        "SELECT state,assignee,revision
        FROM incidents WHERE id=$1 AND ($2::text IS NULL OR team=$2) FOR UPDATE",
    )
    .bind(uid)
    .bind(team(c))
    .fetch_one(&mut *tx)
    .await?;
    // 频次增加不抢占处理权。处置、交接、恢复或升级后，过期页面必须重新核对事件。
    if state == "resolved"
        || ((c.user.admin() || b.get("revision").is_some())
            && b["revision"].as_i64() != Some(revision))
    {
        return Err(Fault::conflict("告警已变化，请刷新后重新处理"));
    }
    let owner = assignee.as_deref();
    if owner
        .is_some_and(|v| v.starts_with("operator/") && v != c.user.actor && c.user.role != "admin")
    {
        return Err(Fault::denied());
    }
    let (state, assigned, mute) = match op {
        "ack" if state == "open" => ("acknowledged", Some(c.user.actor.as_str()), None),
        "handoff" if c.user.admin() && state == "acknowledged" => ("open", None, None),
        "mute" => (
            "muted",
            owner,
            Some(now() + int(&b["seconds"], 900, 30, 86400)? as f64),
        ),
        "unmute" if state == "muted" => (
            if owner.is_some() {
                "acknowledged"
            } else {
                "open"
            },
            owner,
            None,
        ),
        "ack" | "handoff" | "unmute" => return Err(Fault::conflict("告警状态已变化")),
        _ => return Err(Fault::bad("告警操作无效")),
    };
    let item:V=sqlx::query_scalar("UPDATE incidents AS i SET state=$2,assignee=$3,muted_until=$4,revision=revision+1
        WHERE id=$1 AND ($5::text IS NULL OR team=$5) AND resolved_at IS NULL RETURNING to_jsonb(i)")
        .bind(uid).bind(state).bind(assigned).bind(mute).bind(team(c)).fetch_one(&mut *tx).await?;
    crate::store::audit_tx(
        &mut tx,
        &c.user,
        &format!("alert.{op}"),
        uid,
        reason,
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(item)
}

pub async fn record(
    c: &Call,
    route: &str,
    status: u16,
    ms: i32,
    reason: &str,
    stream: bool,
) -> Result<()> {
    let (st, u, sid, rid) = (&c.st, &c.user, c.sid.as_str(), c.rid.as_str());
    let (trace, outcome) = crate::trace::record(status, ms, stream);
    sqlx::query("INSERT INTO requests(rid,ts,team,account,sid,route,status,ms,reason,api,actor,trace,outcome)
        VALUES($1,$2,$3,$4,CASE WHEN $5='' THEN coalesce((SELECT sid FROM events WHERE rid=$1 ORDER BY seq LIMIT 1),'')
        ELSE $5 END,$6,$7,$8,$9,$10,$11,$12,$13)")
        .bind(rid).bind(now()).bind(&u.team).bind(&u.account).bind(sid).bind(route).bind(status as i32)
        .bind(ms).bind(reason).bind(&st.instance).bind(&u.actor).bind(trace).bind(outcome).execute(&st.db).await?;
    if !stream {
        crate::otlp::enqueue(rid)
    }
    if status >= 500 || status == 429 {
        let msg = match reason {
            "quota" => "账户配额不足",
            "team_quota" => "工作区配额不足",
            "queue" => "单实例排队已满",
            "capacity" => "资源池无可用容量",
            "deadline" => "请求超时",
            "storage" => "快照存储不足",
            "dependency" => "依赖不可用",
            "guest" => "客体服务异常",
            "tool_upstream" => "工具服务不可用或响应超出范围",
            "tool_delivery" => "工具调用已返回，沙箱写入未确认",
            _ => "执行节点操作失败",
        };
        incident(
            st,
            &u.team,
            sid,
            reason,
            if status == 429 { "warning" } else { "critical" },
            msg,
            rid,
        )
        .await?;
    }
    Ok(())
}

pub async fn webhook(st: &Store, body: V) -> Result<()> {
    for alert in body["alerts"]
        .as_array()
        .ok_or_else(|| Fault::bad("缺少告警"))?
    {
        let title = label(&alert["labels"], "alertname", 100)?;
        let fingerprint = label(alert, "fingerprint", 120)?;
        let key = format!("prom:{title}:{fingerprint}");
        if alert["status"] == "resolved" {
            sqlx::query("UPDATE incidents SET state='resolved',resolved_at=$2 WHERE team='' AND reason=$1 AND resolved_at IS NULL")
                .bind(key).bind(now()).execute(&st.db).await?;
        } else {
            let msg = alert["annotations"]["summary"].as_str().unwrap_or(title);
            let dims = ["pool", "node", "resource", "job", "dependency"]
                .into_iter()
                .filter_map(|k| alert["labels"][k].as_str())
                .collect::<Vec<_>>()
                .join(" / ");
            incident(
                st,
                "",
                "",
                &key,
                alert["labels"]["severity"].as_str().unwrap_or("warning"),
                &format!("{msg} {dims}"),
                "",
            )
            .await?;
        }
    }
    Ok(())
}
pub async fn incident(
    st: &Store,
    team: &str,
    sid: &str,
    reason: &str,
    level: &str,
    message: &str,
    rid: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO incidents(id,team,sid,reason,severity,message,first_at,last_at,rid)
        VALUES($1,$2,$3,$4,$5,$6,$7,$7,$8) ON CONFLICT(team,sid,reason) WHERE resolved_at IS NULL
        DO UPDATE SET last_at=excluded.last_at,hits=incidents.hits+1,rid=excluded.rid,message=excluded.message")
        .bind(id("inc")).bind(team).bind(sid).bind(reason).bind(level).bind(message).bind(now()).bind(rid).execute(&st.db).await?;
    Ok(())
}
pub async fn maintenance(st: &Store) -> Result<()> {
    let ts = now();
    crate::filetools::expire(st).await?;
    sqlx::query("DELETE FROM port_grants WHERE expires<=$1")
        .bind(ts)
        .execute(&st.db)
        .await?;
    // 临时密钥也占用工作区名额。到期即时拒绝，后台再清除过期摘要。
    sqlx::query("DELETE FROM objects WHERE kind='key' AND data->'debug'='true' AND (data->>'expiresAt')::float8<=$1")
        .bind(ts).execute(&st.db).await?;
    sqlx::query("DELETE FROM pressure_reservations WHERE expires<=$1")
        .bind(ts)
        .execute(&st.db)
        .await?;
    sqlx::query("DELETE FROM pressure_events WHERE ts<$1")
        .bind(ts - 7. * 86400.)
        .execute(&st.db)
        .await?;
    sqlx::query("DELETE FROM admissions WHERE ts<$1")
        .bind(ts - 60.)
        .execute(&st.db)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE state='deleted' AND expires<$1")
        .bind(ts)
        .execute(&st.db)
        .await?;
    sqlx::query("DELETE FROM deletion_receipts WHERE completed < $1")
        .bind(ts - 90. * 86400.)
        .execute(&st.db)
        .await?;
    // 分片视图没有 ctid，按全局序号清理，同时删除迁移副本。
    sqlx::query("DELETE FROM events WHERE seq IN (SELECT seq FROM events WHERE ts<$1 LIMIT 10000)")
        .bind(ts - 14. * 86400.)
        .execute(&st.db)
        .await?;
    for (table, days) in [
        ("watermarks", 7.),
        ("requests", 7.),
        ("forks", 1.),
        ("samples", 7.),
        ("audit", 90.),
        ("runtime_logs", 7.),
    ] {
        sqlx::query(&format!(
            "DELETE FROM {table} WHERE ctid IN (SELECT ctid FROM {table} WHERE ts<$1 LIMIT 10000)"
        ))
        .bind(ts - days * 86400.)
        .execute(&st.db)
        .await?;
    }
    Ok(())
}
