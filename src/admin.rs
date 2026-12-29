//! 运维视角只开放元数据和生命周期控制，不提供跨租户命令、文件、密钥或客体代理接口。
use crate::{
    console, gateway::*, identity, model::*, observe, pools, quota, store::*, worker::Job,
};
use axum::response::Response;
use redis::AsyncCommands;
use serde_json::{Value as V, json};
use std::time::Duration;

pub async fn dispatch(c: &Call, path: &[&str]) -> Result<Response> {
    let st = &c.st;
    let u = &c.user;
    if !u.admin() {
        return Err(Fault::denied());
    }
    let body = c.body()?;
    let value = match (c.method.as_str(), path) {
        // 管理票据不绑定租户地域，按当前控制面配置显示部署地域。
        ("GET", ["me"]) => {
            let setup = u.role == "admin" && sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS(SELECT FROM settings WHERE name='initial_admin') AND NOT EXISTS(SELECT FROM accounts WHERE login NOT IN ('demo','other'))",
            ).fetch_one(&st.db).await?;
            json!({"role":u.role,"actor":u.actor,"region":crate::placement::region(),"setupRequired":setup})
        }
        ("POST", ["setup"]) => {
            u.root()?;
            let email = crate::mailer::email(&body)?;
            let title = label(&body, "title", 48)?;
            let token = format!("ops_{}", random(32));
            let actor = format!("operator/admin/{}", random(6));
            let mut tx = st.db.begin().await?;
            // 唯一键裁决跨副本并发，已有业务账号的升级环境不允许补领初始密钥。
            let created = sqlx::query("INSERT INTO settings(name,data) SELECT 'initial_admin',$1 WHERE NOT EXISTS(SELECT FROM accounts WHERE login NOT IN ('demo','other')) ON CONFLICT DO NOTHING")
                .bind(json!({"digest":digest(&token),"actor":actor}))
                .execute(&mut *tx).await?;
            if created.rows_affected() == 0 {
                return Err(Fault::conflict("初始化已完成"));
            }
            let (account, team) =
                crate::workspace::personal_tx(&mut tx, &email, Some((u, title)), &c.rid).await?;
            let owner = User {
                account: account.clone(),
                team: team.clone(),
                actor: account.clone(),
                role: "tenant".into(),
                access: "owner".into(),
                ..Default::default()
            };
            let key =
                crate::resources::key_tx(&mut tx, &owner, None, false, json!({}), false, &c.rid)
                    .await?;
            audit_tx(&mut tx, u, "admin.setup", &actor, "初始化工作区", &c.rid).await?;
            tx.commit().await?;
            json!({"adminToken":token,"apiKey":key["secret"],"account":account,"team":team})
        }
        ("POST" | "DELETE", ["artifacts"]) => crate::oci::manage(c, &body).await?,
        ("GET" | "PUT" | "DELETE", ["import-policy"]) => {
            crate::builds::policy::manage(c, &body).await?
        }
        ("GET", ["mailer"]) => crate::mailer::manage(st, u, "show", &body, &c.rid).await?,
        ("PUT", ["mailer"]) => crate::mailer::manage(st, u, "configure", &body, &c.rid).await?,
        ("POST", ["mailer", "test"]) => crate::mailer::manage(st, u, "test", &body, &c.rid).await?,
        ("DELETE", ["mailer"]) => crate::mailer::manage(st, u, "remove", &body, &c.rid).await?,
        ("GET", ["monitor"]) => observe::monitor(c).await?,
        ("GET", ["billing"]) => crate::billing::report(c).await?,
        ("GET", ["requests", rid]) => crate::trace::evidence(c, rid, false).await?,
        ("POST", ["requests", rid, "export"]) => crate::trace::evidence(c, rid, true).await?,
        ("GET", ["sandboxes"]) => console::instances(c).await?,
        ("GET", ["governance"]) => crate::governance::report(c).await?,
        ("GET", ["sandboxes", sid]) => inspect(c, sid).await?,
        ("POST", ["sandboxes", sid, "actions"]) => operate(c, sid, &body).await?,
        ("GET", ["accounts"]) => identity::accounts(st).await?,
        ("POST", ["accounts"]) => identity::create_account(st, u, &body, &c.rid).await?,
        ("PATCH", ["accounts", aid]) => identity::set_account(st, u, aid, &body, &c.rid).await?,
        ("GET", ["accounts", aid, "quota"]) => account_quota(c, aid).await?,
        ("PATCH", ["accounts", aid, "teams", team, "quota"]) => {
            quota::set_team(st, u, aid, team, &body, &c.rid).await?
        }
        ("GET", ["quotas"]) => {
            let data: V = sqlx::query_scalar("SELECT data FROM settings WHERE name='quotas'")
                .fetch_one(&st.db)
                .await?;
            json!({"limits":data,"max":quota::maximum()})
        }
        ("PATCH", ["quotas"]) => identity::defaults(st, u, &body, &c.rid).await?,
        ("GET", ["applications"]) => quota::applications(st, u, None).await?,
        ("POST", ["applications", uid]) => quota::decide(st, u, uid, &body, &c.rid).await?,
        ("GET", ["workers", "identities"]) => crate::node_identity::list(c).await?,
        ("PUT" | "DELETE", ["workers", "identities", node]) => {
            crate::node_identity::manage(c, node, &body).await?
        }
        ("POST", ["workers", "ssh"]) => crate::ssh_worker::enroll(c, &body).await?,
        ("GET", ["workers", "ssh"]) => crate::ssh_worker::status(c, None).await?,
        ("GET", ["workers", "ssh", node]) => crate::ssh_worker::status(c, Some(node)).await?,
        (_, ["distribution", tail @ ..]) => crate::distribution::control::manage(c, tail, &body).await?,
        ("GET", ["pools"]) => json!(pools::forecast::admin_overview(st).await?),
        ("POST", ["pools"]) => pools::create(st, u, &body, &c.rid).await?,
        ("POST", ["pools", key, "check"]) => {
            u.operator()?;
            pools::check(st, key).await?
        }
        ("PATCH", ["pools", key]) => pools::update(st, u, key, &body, &c.rid).await?,
        ("DELETE", ["pools", key]) => pools::remove(st, u, key, &body, &c.rid).await?,
        ("GET", ["pools", key, "history"]) => {
            let rows:Vec<V>=sqlx::query_scalar("SELECT to_jsonb(w) FROM watermarks w WHERE pool=$1 AND ts>$2 ORDER BY ts DESC LIMIT 1440")
                .bind(key).bind(now()-21600.).fetch_all(&st.db).await?;
            json!(rows)
        }
        ("PATCH", ["nodes", node]) => node_control(c, node, &body).await?,
        ("POST", ["nodes", node, "drain"]) => drain(c, node, &body).await?,
        ("GET", [kind @ ("events" | "requests" | "incidents" | "audit")]) => {
            observe::history(c, kind).await?
        }
        ("POST", ["incidents", uid]) => observe::acknowledge(c, uid).await?,
        ("GET", ["incidents", uid]) => crate::oncall::detail(c, uid).await?,
        ("GET", ["commands"]) => {
            let records: Vec<V> = sqlx::query_scalar(
                "SELECT to_jsonb(t) FROM commands t WHERE ($1='' OR sid=$1 OR id=$1 OR rid=$1)
                ORDER BY created DESC LIMIT 300",
            )
            .bind(c.q("q"))
            .fetch_all(&st.db)
            .await?;
            json!(records)
        }
        ("GET", ["stack"]) => stack(c).await?,
        ("POST", ["stack", "test"]) => {
            u.operator()?;
            st.redis
                .clone()
                .set_ex::<_, _, ()>(st.key("alert-test"), 1, 35)
                .await?;
            st.audit(
                u,
                "alert.drill",
                "OpenSandboxDeliveryTest",
                "35 秒后自动恢复",
                &c.rid,
            )
            .await?;
            json!({"name":"OpenSandboxDeliveryTest","until":now()+35.})
        }
        _ => return Err(Fault::absent()),
    };
    Ok(ok(value))
}

async fn account_quota(c: &Call, aid: &str) -> Result<V> {
    let mut summary = quota::summary(&c.st, aid).await?;
    let stats:V=sqlx::query_scalar("SELECT jsonb_build_object('requests',count(*),
        'rejections',count(*) FILTER (WHERE status=429),'errors',count(*) FILTER (WHERE status>=500),
        'recent',max(ts),'p95',percentile_cont(.95) WITHIN GROUP(ORDER BY ms))
        FROM requests WHERE account=$1 AND ts>$2").bind(aid).bind(now()-86400.).fetch_one(&c.st.db).await?;
    summary["day"] = stats;
    summary["applications"] = quota::applications(&c.st, &c.user, Some(aid)).await?;
    Ok(summary)
}

async fn session(st: &Store, sid: &str) -> Result<Session> {
    let doc: V = sqlx::query_scalar("SELECT doc FROM sessions WHERE id=$1 AND state<>'deleted'")
        .bind(sid)
        .fetch_one(&st.db)
        .await?;
    Ok(serde_json::from_value(doc)?)
}
async fn inspect(c: &Call, sid: &str) -> Result<V> {
    let s = session(&c.st, sid).await?;
    let mut j = Job::new(&s.team, sid, "inspect", V::Null, &c.rid);
    j.admin = true;
    let mut row = if s.inflight {
        s.detail(true)
    } else {
        tokio::time::timeout(Duration::from_secs(2), j.route(&c.st))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_else(|| s.detail(true))
    };
    let snaps:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'created',created,'status',data->'status',
        'size',data->'size','expiresAt',data->'expiresAt') FROM objects WHERE team=$1 AND kind='snapshot' AND data->>'source'=$2")
        .bind(&s.team).bind(sid).fetch_all(&c.st.db).await?;
    row["snapshots"] = json!(snaps);
    row["checkpoints"] = json!(
        s.points
            .iter()
            .map(|p| json!({"at":p.at,"generation":p.generation,"size":p.size}))
            .collect::<Vec<_>>()
    );
    Ok(row)
}

async fn operate(c: &Call, sid: &str, b: &V) -> Result<V> {
    c.user.operator()?;
    let reason = label(b, "reason", 300)?;
    let action = label(b, "action", 24)?;
    let s = session(&c.st, sid).await?;
    if b["revision"].as_i64() != Some(s.revision) {
        return Err(Fault::conflict("状态已变化，请刷新并重新确认"));
    }
    let args = match action {
        "pause" | "connect" | "reconcile" | "checkpoint" => json!({}),
        "pitr" => json!({"at":b["at"].as_f64().ok_or_else(||Fault::bad("缺少恢复时间"))?}),
        "snapshot" => json!({"retentionSeconds":3600}),
        "resize" => merge(
            s.cfg.shape.patch(b)?.value(),
            json!({"expected":s.cfg.shape}),
        ),
        "renew" => json!({"timeout":int(&b["timeout"],300,1,604800)?}),
        _ => return Err(Fault::denied()),
    };
    let id = id("op");
    let u = User {
        team: s.team.clone(),
        ..c.user.clone()
    };
    let mut tx = c.st.db.begin().await?;
    sqlx::query(
        "INSERT INTO commands(id,sid,actor,action,params,reason,before_state,status,rid,created)
        VALUES($1,$2,$3,$4,$5,$6,$7,'running',$8,$9)",
    )
    .bind(&id)
    .bind(sid)
    .bind(&u.actor)
    .bind(action)
    .bind(&args)
    .bind(reason)
    .bind(s.detail(true))
    .bind(&c.rid)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    audit_tx(
        &mut tx,
        &u,
        &format!("ops.{action}.begin"),
        sid,
        reason,
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    // 版本校验要在 Worker 的单会话锁内再做一次，防止工单审批和实际执行之间发生变更。
    let mut j = Job::new(
        &s.team,
        sid,
        action,
        merge(args, json!({"_revision":s.revision})),
        &c.rid,
    );
    j.admin = true;
    let result = j.route(&c.st).await;
    let status = match &result {
        Ok(_) => "succeeded",
        Err(e) if e.code >= 500 => "unknown",
        Err(_) => "failed",
    };
    let after = session(&c.st, sid)
        .await
        .map(|s| s.detail(true))
        .unwrap_or(V::Null);
    let mut tx = c.st.db.begin().await?;
    sqlx::query("UPDATE commands SET status=$2,after_state=$3,finished=$4 WHERE id=$1")
        .bind(&id)
        .bind(status)
        .bind(&after)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    audit_tx(
        &mut tx,
        &u,
        &format!("ops.{action}.{status}"),
        sid,
        &id,
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    result?;
    Ok(json!({"id":id,"status":status,"instance":after}))
}
async fn node_control(c: &Call, node: &str, b: &V) -> Result<V> {
    c.user.operator()?;
    let reason = label(b, "reason", 300)?;
    let mut tx = c.st.db.begin().await?;
    let (mut mode, mut limits, mut pool, revision): (String, V, String, i64) =
        sqlx::query_as("SELECT mode,limits,pool,revision FROM nodes WHERE id=$1 FOR UPDATE")
            .bind(node)
            .fetch_one(&mut *tx)
            .await?;
    let original = pool.clone();
    if b["revision"].as_i64() != Some(revision) {
        return Err(Fault::conflict(
            "节点策略或执行代次已变化，请刷新后重新确认",
        ));
    }
    if let Some(m) = b["mode"].as_str() {
        if !matches!(m, "ready" | "paused" | "draining") {
            return Err(Fault::bad("节点状态无效"));
        }
        mode = m.into();
    }
    if let Some(target) = b["pool"].as_str().filter(|v| *v != pool) {
        c.user.root()?;
        let ok: bool = sqlx::query_scalar(
            "SELECT dst.kind='gvisor' AND src.kind='gvisor'
            FROM pools dst JOIN pools src ON src.id=$2 WHERE dst.id=$1 FOR SHARE OF dst,src",
        )
        .bind(target)
        .bind(&pool)
        .fetch_one(&mut *tx)
        .await?;
        if !ok {
            return Err(Fault::conflict("仅 gVisor 执行节点可在 gVisor 池之间迁移"));
        }
        let pinned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions WHERE node=$1 AND state<>'deleted')
            OR EXISTS(SELECT 1 FROM objects WHERE data->>'node'=$1 AND kind IN ('volume','snapshot'))")
            .bind(node).fetch_one(&mut *tx).await?;
        if pinned {
            return Err(Fault::conflict("节点仍有会话、存储卷或快照，不能迁移"));
        }
        sqlx::query("UPDATE ssh_workers SET pool=$2 WHERE node=$1")
            .bind(node)
            .bind(target)
            .execute(&mut *tx)
            .await?;
        pool = target.into()
    }
    if let Some(shape) = b["limits"].as_object() {
        c.user.root()?;
        for (k, v) in shape {
            // 分片与弹性余量属于节点调度策略，仅管理员可改；零值恢复默认行为。
            if matches!(k.as_str(), "shard" | "reservePercent") {
                let max = if k == "shard" { 255 } else { 90 };
                limits[k] = json!(int(v, -1, 0, max)?);
                continue;
            }
            if !matches!(&**k, "active" | "cpuCount" | "memoryMB" | "diskSizeMB") {
                return Err(Fault::bad("未知资源项"));
            }
            // 零容量只关闭新分配，不中断现有任务，也不改变租户可申请的配额范围。
            limits[k] = if v.as_f64() == Some(0.) {
                json!(0)
            } else {
                json!(quota::validate(k, v)?)
            };
        }
    }
    let row:V=sqlx::query_scalar("UPDATE nodes AS n SET mode=$2,limits=$3,pool=$4,revision=revision+1 WHERE id=$1 RETURNING to_jsonb(n)-'instance'-'storage_id'")
        .bind(node).bind(&mode).bind(&limits).bind(&pool).fetch_one(&mut *tx).await?;
    audit_tx(
        &mut tx,
        &c.user,
        "node.policy",
        node,
        &format!(
            "{reason} · v{revision} → v{} · {mode} · {pool} · {limits}",
            revision + 1
        ),
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    if original != pool {
        // 首个 Worker 调入后无需等待后台探测。原池移走最后一个节点时也应立即显示离线。
        let affected: Vec<String> =
            sqlx::query_scalar("SELECT id FROM pools WHERE kind='gvisor' AND id IN ($1,$2)")
                .bind(original)
                .bind(pool)
                .fetch_all(&c.st.db)
                .await?;
        for id in affected {
            pools::check(&c.st, &id).await?;
        }
    }
    Ok(row)
}
async fn drain(c: &Call, node: &str, b: &V) -> Result<V> {
    c.user.operator()?;
    let reason = label(b, "reason", 300)?;
    if b["confirm"] != node {
        return Err(Fault::bad("请输入节点标识确认排空"));
    }
    let policy = node_control(
        c,
        node,
        &json!({"mode":"draining","reason":reason,"revision":b["revision"]}),
    )
    .await?;
    let rows = c.st.list(None, Some(node)).await?;
    let mut migrated = vec![];
    let mut done = vec![];
    let mut skipped = vec![];
    let mut failed = vec![];
    for s in rows.iter().filter(|s| s.active()) {
        if s.state != "running" || s.inflight || failed.len() >= 2 {
            skipped.push(&s.id);
            continue;
        }
        let mut j = Job::new(
            &s.team,
            &s.id,
            "pause",
            json!({"_revision":s.revision,"_nodeRevision":policy["revision"]}),
            &c.rid,
        );
        j.admin = true;
        match j.route(&c.st).await {
            Ok(row) if row["state"] == "paused" && b["migrate"] == true => {
                let wake = Job::new(&s.team, &s.id, "connect", V::Null, &c.rid);
                let moved = async {
                    let target = crate::scheduler::relocate(
                        &c.st,
                        &wake,
                        node,
                        Some((
                            policy["revision"].as_i64().unwrap_or(-1),
                            row["revision"].as_i64().unwrap_or(-1),
                        )),
                        false,
                    )
                    .await?;
                    wake.send(&c.st, target).await
                }
                .await;
                if moved.is_ok() {
                    migrated.push(&s.id)
                } else {
                    failed.push(&s.id)
                }
            }
            Ok(row) if row["state"] == "paused" => done.push(&s.id),
            Ok(_) => skipped.push(&s.id),
            Err(_) => failed.push(&s.id),
        }
    }
    let summary = json!({"paused":done,"migrated":migrated,"skipped":skipped,"failed":failed});
    c.st.audit(&c.user, "node.drain", node, &summary.to_string(), &c.rid)
        .await?;
    Ok(summary)
}
async fn stack(c: &Call) -> Result<V> {
    // 与部署脚本共用回环端口，避免并行部署时误把另一套监控的健康状态展示给值班人员。
    let prom = url(port("OPENSANDBOX_PROMETHEUS_PORT", 19090));
    let grafana = url(port("OPENSANDBOX_GRAFANA_PORT", 13000));
    let alert = url(port("OPENSANDBOX_ALERTMANAGER_PORT", 19093));
    let mut res = json!({"prometheus":prom,"grafana":grafana,
        "alertmanager":alert,"targets":[],"grafanaReady":false});
    if let Ok(r) =
        c.st.http
            .get(format!("{prom}/api/v1/targets?state=active"))
            .timeout(Duration::from_secs(2))
            .send()
            .await
        && let Ok(body) = r.json::<V>().await
    {
        res["targets"] =
            json!(body["data"]["activeTargets"].as_array().into_iter().flatten().map(|t|
            json!({"job":t["labels"]["job"],"health":t["health"],"last":t["lastScrape"],
                "duration":t["lastScrapeDuration"]})).collect::<Vec<_>>());
    }
    res["grafanaReady"] = json!(
        c.st.http
            .get(format!("{grafana}/api/health"))
            .timeout(Duration::from_secs(1))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    );
    Ok(res)
}
