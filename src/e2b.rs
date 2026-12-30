//! E2B 控制面、envd Connect JSON 数据面与 Code Interpreter NDJSON。
use crate::{
    auth::{header, with_tokens},
    catalog,
    gateway::*,
    model::*,
    store::Store,
};
use axum::{
    body::{Body, Bytes},
    http::HeaderValue,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value as V, json};
use std::{convert::Infallible, time::Duration};
use tokio_stream::wrappers::ReceiverStream;

pub async fn dispatch(c: &Call, p: &[&str]) -> Result<Response> {
    let st = &c.st;
    let u = &c.user;
    match (c.method.as_str(), p) {
        ("GET", ["capabilities"]) => crate::launch::capabilities(c).await,
        ("GET" | "DELETE", ["operations", op]) => crate::launch::operation(c, op).await,
        ("POST", ["sandboxes"]) => {
            let mut body = c.body()?;
            if let Some(key) = body["templateID"].as_str().filter(|s| s.contains('/')) {
                // 全名只能命中当前工作区的快照，不能回落到同名模板。
                let team = snapshot_team(c).await?;
                let name = snapshot_local(&team, key)?;
                let item = crate::storage::snapshot_item(st, &u.team, &name).await?;
                body["templateID"] = item["id"].clone();
            }
            // 首命令仅属于本次同步请求。不能落入模板、调度载荷或幂等重放。
            let first = body
                .as_object_mut()
                .unwrap()
                .remove("firstCommand")
                .map(|proc| first_command(c, &proc))
                .transpose()?;
            let result = catalog::create(st, u, &body, c.idempotency(), &c.rid).await?;
            let mut reply = with_tokens(st, u, result).await?;
            if let Some(task) = first {
                let sid = reply["sandboxID"].as_str().ok_or_else(Fault::absent)?;
                let started = std::time::Instant::now();
                // 创建已成功，命令失败也必须返回实例句柄，避免调用方重建或泄漏配额。
                let result = c.job(sid, "call", task).route(st).await;
                crate::trace::stage("firstCommand", started.elapsed().as_millis() as i32);
                reply["firstCommand"] =
                    result.unwrap_or_else(|e| json!({"error":{"code":e.code,"reason":e.reason}}));
            }
            Ok(created(reply))
        }
        ("GET", ["sandboxes"]) => crate::launch::list(c).await,
        ("GET", ["sandboxes", sid, "lineage"]) => lineage(c, sid).await,
        ("GET", ["sandboxes", sid, "metrics"]) => {
            st.get(&u.team, sid).await?;
            let (start, end) = crate::observe::window(c)?;
            // 仅返回实际采样的运行区间。暂停或节点失联期间没有样本，不能补零。
            let rows: Vec<(f64, V)> = sqlx::query_as(
                "SELECT ts,values_json FROM samples
                WHERE team=$1 AND sid=$2 AND ts BETWEEN $3 AND $4 AND values_json ? 'cpuPercent'
                ORDER BY ts DESC LIMIT 10000",
            )
            .bind(&u.team)
            .bind(sid)
            .bind(start)
            .bind(end)
            .fetch_all(&st.db)
            .await?;
            let out = rows.into_iter().rev().map(|(ts, r)| json!({
                "timestamp":iso(ts),"cpuUsedPct":r["cpuPercent"],"cpuCount":r["cpuCount"],
                "memUsed":r["memoryBytes"],"memTotal":r["memoryMB"].as_u64().unwrap_or_default()*MIB,
                "memCache":r["memoryCache"],"diskUsed":r["diskBytes"],
                "diskTotal":r["diskSizeMB"].as_u64().unwrap_or_default()*MIB
            })).collect::<Vec<_>>();
            Ok(ok(json!(out)))
        }
        ("GET", ["sandboxes", sid, "activity"]) => {
            let s = st.get(&u.team, sid).await?;
            let mut result = if s.state == "running" && !s.inflight && !s.light_sleep {
                c.job(sid, "observe", json!({"op":"busy"}))
                    .route(st)
                    .await?
            } else {
                json!({"busy":s.inflight,"jobs":[]})
            };
            // 旧镜像的 busy 响应没有进程明细。
            if result.get("jobs").is_none() {
                result["jobs"] = json!([]);
            }
            result["state"] = json!(s.state);
            if s.light_sleep {
                result["sleepMode"] = json!("light");
            }
            result["inflight"] = json!(s.inflight);
            result["protectBackground"] = json!(s.cfg.protect_background);
            result["lastActivityAt"] = json!(iso(s.last));
            result["lifecycle"] = s.detail(false)["lifecycle"].take();
            Ok(ok(result))
        }
        ("GET", ["sandboxes", sid, "commands"]) => Ok(ok(c
            .job(sid, "observe", json!({"op":"processes"}))
            .route(st)
            .await?)),
        ("GET", ["sandboxes", sid, "commands", pid, "logs"]) => {
            let offset = |k| {
                if c.q(k).is_empty() {
                    Ok(0u64)
                } else {
                    c.q(k)
                        .parse()
                        .map_err(|_| Fault::bad("日志偏移量应为非负整数"))
                }
            };
            let pid = pid.parse::<u32>().map_err(|_| Fault::bad("进程 ID 无效"))?;
            Ok(ok(c
                .job(
                    sid,
                    "observe",
                    json!({"op":"logs","pid":pid,
               "stdoutOffset":offset("stdoutOffset")?,"stderrOffset":offset("stderrOffset")?}),
                )
                .route(st)
                .await?))
        }
        ("GET", ["sandboxes", sid]) => {
            let s = st.get(&u.team, sid).await?;
            if !matches!(s.state.as_str(), "paused" | "running")
                && !(s.state == "resizing" && s.cfg.autoscaling.is_some())
            {
                return Err(Fault::conflict(format!("沙箱当前处于 {}", s.state)));
            }
            // 只在创建和显式连接时签发访问令牌。轮询详情不能获取新的执行权限。
            Ok(ok(s.sdk_detail()))
        }
        ("DELETE", ["sandboxes", sid]) => {
            c.job(sid, "delete", V::Null).route(st).await?;
            Ok(empty())
        }
        (
            "POST",
            [
                "sandboxes",
                sid,
                op @ ("connect" | "resume" | "pause" | "timeout"),
            ],
        ) => {
            let b = c.body()?;
            if *op != "pause" && !crate::storage::snapshot_memory(&b)? {
                return Err(Fault::bad("只盘模式只可在暂停或创建快照时指定"));
            }
            if b.get("timeout").is_some() {
                int(&b["timeout"], 300, 1, 604800)?;
            }
            // 官方 SDK 连接时总会携带 timeout。无生命周期权限时只检查运行状态，不续期或唤醒。
            if *op == "connect" && !u.allows(crate::key_scope::Action::Lifecycle) {
                let s = st.get(&u.team, sid).await?;
                if s.state != "running" || s.light_sleep || s.deadline <= now() || s.cfg.trial {
                    return Err(Fault::conflict("仅能连接运行中的沙箱"));
                }
                return Ok(ok(with_tokens(st, u, s.detail(false)).await?));
            }
            let action = match *op {
                "timeout" => "renew",
                "pause" => "pause",
                _ => "connect",
            };
            let result = c.job(sid, action, b).route(st).await?;
            Ok(if action == "connect" {
                ok(with_tokens(st, u, result).await?)
            } else {
                empty()
            })
        }
        ("POST", ["sandboxes", sid, "fc-volume-mounts"]) => {
            crate::hotmount::append_named(c, sid).await?;
            Ok(empty())
        }
        ("POST", ["sandboxes", sid, "volume-mounts"]) => {
            Ok(ok(crate::hotmount::attach(c, sid).await?))
        }
        ("PATCH", ["sandboxes", sid, "resources"]) => {
            Ok(ok(c.job(sid, "resize", c.body()?).route(st).await?))
        }
        ("GET", ["sandboxes", sid, "network"]) => {
            let mut report = crate::outbound::meter::diagnostics(st, u, sid).await?;
            if report["state"] == "running" && report["nativePolicy"].is_object() {
                // 实际计数只在执行节点上，控制副本不能读取本机同名网卡。
                report["nativeCounters"] = c.job(sid, "native_counters", V::Null).route(st).await?;
            }
            Ok(ok(report))
        }
        ("PUT", ["sandboxes", sid, "network"]) => {
            let body = c.body()?;
            if !body.is_object() {
                return Err(Fault::bad("请提交出网配置"));
            }
            c.job(
                sid,
                "update",
                json!({"outbound":body,"_allowProvider":u.secret_access()}),
            )
            .route(st)
            .await?;
            Ok(ok(V::Null))
        }
        ("PATCH", ["sandboxes", sid]) => {
            let body = c.body()?;
            if body.get("outbound").is_some() {
                return Err(Fault::bad("出网策略请使用 PUT network"));
            }
            Ok(ok(c.job(sid, "update", body).route(st).await?))
        }
        ("POST", ["sandboxes", sid, "snapshots"]) => {
            let mut b = c.body()?;
            let team = snapshot_team(c).await?;
            if let Some(name) = b["name"].as_str().filter(|n| !n.is_empty()) {
                b["name"] = json!(snapshot_local(&team, name)?);
            }
            Ok(created(snapshot(
                c.job(sid, "snapshot", b).route(st).await?,
                &team,
            )))
        }
        ("GET", ["snapshots", tag]) => {
            let team = snapshot_team(c).await?;
            let key = snapshot_path(&team, tag)?;
            let obj = crate::storage::snapshot_item(st, &u.team, &key).await?;
            if !u.visible(obj["_cfg"]["exclusive"].as_str().unwrap_or_default()) {
                return Err(Fault::absent());
            }
            Ok(ok(snapshot(crate::storage::snapshot_view(u, obj), &team)))
        }
        ("PATCH", ["snapshots", tag]) => {
            let team = snapshot_team(c).await?;
            let key = snapshot_path(&team, tag)?;
            Ok(ok(snapshot(
                crate::storage::edit_snapshot(st, u, &key, &c.body()?, &c.rid).await?,
                &team,
            )))
        }
        ("GET", ["snapshots"]) => {
            let (sandbox, template) = u.resource_scope();
            let (offset, limit) = pagination(c)?;
            if limit > 100 {
                return Err(Fault::bad("快照每页最多 100 条"));
            }
            let team = snapshot_team(c).await?;
            let filter = c.q("name");
            let local = filter.split_once('/').map_or(filter, |(_, name)| name);
            let base = local.split_once(':').map_or(local, |(base, _)| base);
            let exact = if crate::storage::snapshot_segment(base) {
                Some(snapshot_local(&team, filter.trim_end_matches(':'))?)
            } else {
                None
            };
            let rows:Vec<V>=sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND kind='snapshot'
                AND data->>'status'='ready' AND (data->>'expiresAt')::float8>$2
                AND coalesce(data->'_cfg'->>'exclusive','') IN ('',$9)
                AND ($3='' OR data->>'source'=$3)
                AND ($4='' OR (coalesce(data->>'anonymous','false')='false' AND CASE
                    WHEN $10::text IS NULL THEN strpos(lower($11 || '/' || name),lower($4))>0
                    WHEN strpos($4,':')>0 THEN name=$10 ELSE split_part(name,':',1)=split_part($10,':',1) END))
                AND ($7::text IS NULL OR data->>'source'=$7) AND ($8::text IS NULL OR data->>'template'=$8)
                ORDER BY created DESC,id LIMIT $5 OFFSET $6")
                .bind(&u.team).bind(now()).bind(c.q("sandboxID")).bind(c.q("name")).bind(limit+1).bind(offset)
                .bind(sandbox).bind(template).bind(u.subject()).bind(exact).bind(&team)
                .fetch_all(&st.db).await?;
            Ok(page(
                rows.into_iter()
                    .map(|r| snapshot(crate::storage::snapshot_view(u, r), &team))
                    .collect(),
                offset,
                limit,
            ))
        }
        ("DELETE", ["templates" | "snapshots", tag]) => {
            let team = snapshot_team(c).await?;
            let key = snapshot_path(&team, tag)?;
            let obj = crate::storage::snapshot_item(st, &u.team, &key).await?;
            u.check_target(
                obj["source"].as_str().unwrap_or_default(),
                obj["template"].as_str().unwrap_or_default(),
            )?;
            u.check_env(&serde_json::from_value(obj["_cfg"].clone())?)?;
            delete_snapshot(c, &obj).await?;
            Ok(empty())
        }
        ("POST", ["sandboxes", sid, "fork"]) => fork(c, sid).await,
        ("GET", ["health"]) => {
            if st.get(&u.team, &c.sid).await?.state == "running" {
                Ok(ok(json!(true)))
            } else {
                Err(Fault::worker("沙箱未运行"))
            }
        }
        ("POST", ["execute"]) => crate::cells::execute(c).await,
        ("POST", ["contexts", ctx, "cancel"]) => {
            let b = c.body()?;
            let execution = b["execution_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Fault::bad("缺少执行请求号"))?;
            let result = c
                .job(
                    &c.sid,
                    "observe",
                    json!({"op":"code_cancel","context_id":ctx,"execution_id":execution}),
                )
                .route(st)
                .await?;
            Ok(ok(result))
        }
        ("POST", ["contexts"]) => {
            let b = c.body()?;
            let lang = b["language"].as_str().unwrap_or("python");
            let cwd = b["cwd"].as_str().unwrap_or("/home/user");
            let r = c
                .guest(json!({"op":"create_context","language":lang,"cwd":cwd}))
                .await?;
            Ok(created(
                json!({"id":r["context_id"],"language":r["language"],"cwd":r["cwd"]}),
            ))
        }
        ("GET", ["contexts"]) => {
            let mut r = c
                .job(&c.sid, "observe", json!({"op":"contexts"}))
                .route(st)
                .await?;
            if let Some(rows) = r["contexts"].as_array_mut() {
                for row in rows {
                    if row["cwd"].is_null() {
                        row["cwd"] = json!("/home/user");
                    }
                }
            }
            Ok(ok(r["contexts"].take()))
        }
        ("DELETE", ["contexts", ctx]) => {
            c.guest(json!({"op":"remove_context","context_id":ctx}))
                .await?;
            Ok(empty())
        }
        ("POST", ["contexts", ctx, "restart"]) => {
            c.guest(json!({"op":"restart_context","context_id":ctx}))
                .await?;
            Ok(empty())
        }
        (
            _,
            ["files"]
            | ["filesystem.Filesystem", "WatchDir"]
            | [
                "sandboxes",
                _,
                "files" | "file-links" | "file-uploads" | "artifacts",
                ..,
            ]
            | ["artifacts", ..],
        ) => crate::filetools::dispatch(c, p).await,
        (
            "POST",
            [
                "filesystem.Filesystem",
                op @ ("Stat" | "Remove" | "MakeDir" | "ListDir" | "Move"),
            ],
        ) => {
            let b = c.body()?;
            let mut task = json!({"op":op,"path":b["path"],"depth":int(&b["depth"],1,1,8)?});
            if *op == "Move" {
                task["path"] = b["source"].clone();
                task["newPath"] = b["destination"].clone();
            }
            let mut res = c.guest(task).await?;
            if *op == "Move" {
                res = c
                    .guest(json!({"op":"Stat","path":b["destination"]}))
                    .await?;
            }
            Ok(ok(res))
        }
        ("POST", ["process.Process", op]) => process(c, op).await,
        ("GET", ["ops"]) | ("GET", ["metrics"]) => usage(c, p[0] == "metrics").await,
        _ => Err(Fault::absent()),
    }
}
// 分叉的临时快照会立即回收。用子实例保存的分叉点补齐历史节点，只沿当前主体可见的边遍历。
async fn lineage(c: &Call, sid: &str) -> Result<Response> {
    let u = &c.user;
    let nodes: Vec<V> = sqlx::query_scalar(
        "WITH RECURSIVE boxes AS (
            SELECT id,state,created,doc->'cfg'->>'source' AS snap,doc->'branch_point' AS point
            FROM sessions WHERE team=$1 AND coalesce(doc->'cfg'->>'exclusive','') IN ('',$2)
            AND doc->'cfg'->>'warm' IS NULL
        ), snapshots AS (
            SELECT id,data->>'source' AS parent,data->>'status' AS state,created
            FROM objects WHERE team=$1 AND kind='snapshot'
            AND coalesce(data->'_cfg'->>'exclusive','') IN ('',$2)
            UNION ALL
            SELECT DISTINCT snap,point->>'source','deleted',(point->>'created')::float8
            FROM boxes WHERE snap IS NOT NULL AND point IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM objects WHERE team=$1 AND id=boxes.snap)
        ), nodes AS (
            SELECT id,'sandbox' AS kind,snap AS parent,state,created FROM boxes
            UNION ALL SELECT id,'snapshot',parent,state,created FROM snapshots
        ), tree AS (
            SELECT * FROM nodes WHERE id=$3 AND kind='sandbox' AND state<>'deleted'
            UNION
            SELECT n.* FROM nodes n JOIN tree t ON n.parent=t.id OR n.id=t.parent
        )
        SELECT jsonb_build_object('id',id,'kind',kind,'parentID',parent,'state',state,'created',created)
        FROM tree ORDER BY created,id",
    )
    .bind(&u.team)
    .bind(u.subject())
    .bind(sid)
    .fetch_all(&c.st.db)
    .await?;
    if nodes.is_empty() {
        return Err(Fault::absent());
    }
    Ok(ok(json!({"nodes":nodes})))
}

async fn fork(c: &Call, sid: &str) -> Result<Response> {
    let st = &c.st;
    let u = &c.user;
    let b = c.body()?;
    if b.get("autoscaling").is_some() {
        return Err(Fault::bad("自动伸缩仅支持新建独立沙箱"));
    }
    // 在建立快照或占用分叉幂等键之前校验，避免不支持的规格仍产生计费资源。
    if let Some(pool) = crate::placement::check(st, u, &b).await? {
        crate::placement::affinity(&pool, st.get(&u.team, sid).await?.cfg.pool.as_deref())?;
    }
    let count = int(&b["count"], 1, 1, 20)?;
    let memory = crate::storage::snapshot_memory(&b)?;
    let timeout = int(&b["timeout"], 300, 1, 604800)?;
    let key = c.idempotency();
    if key.is_some_and(|k| k.is_empty() || k.len() > 128) {
        return Err(Fault::bad("幂等键长度需在 1 到 128 之间"));
    }
    let operation = key.map(digest);
    let fingerprint = digest(format!("{sid}:{b}"));
    if let Some(ref op) = operation {
        // PG 先占位，跨副本重试不会再次执行分叉。若创建者崩溃，保留不确定结果供值班核查。
        let inserted=sqlx::query("INSERT INTO forks(team,operation,fingerprint,ts) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(&u.team).bind(op).bind(&fingerprint).bind(now()).execute(&st.db).await?;
        if inserted.rows_affected() == 0 {
            let (prior, outcomes, error): (String, Option<V>, Option<V>) = sqlx::query_as(
                "SELECT fingerprint,outcomes,error FROM forks WHERE team=$1 AND operation=$2",
            )
            .bind(&u.team)
            .bind(op)
            .fetch_one(&st.db)
            .await?;
            if prior != fingerprint {
                return Err(Fault::conflict("相同幂等键的分叉请求内容不一致"));
            }
            if let Some(e) = error {
                return Err(serde_json::from_value(e)?);
            }
            let results =
                outcomes.ok_or_else(|| Fault::conflict("分叉尚未确认，请使用同一幂等键查询"))?;
            return fork_response(c, results).await;
        }
    }
    let started = std::time::Instant::now();
    let snap = match c
        .job(
            sid,
            if count > 1 && memory {
                "batch_fork"
            } else {
                "snapshot"
            },
            json!({"retentionSeconds":600,"memory":memory}),
        )
        .route(st)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            if let Some(op) = operation {
                sqlx::query("UPDATE forks SET error=$3 WHERE team=$1 AND operation=$2")
                    .bind(&u.team)
                    .bind(op)
                    .bind(json!(&e))
                    .execute(&st.db)
                    .await?;
            }
            return Err(e);
        }
    };
    let captured = started.elapsed().as_millis();
    // 所有分支共享同一份快照，分别过创建配额。等待全部结束后才能回收快照。
    let args = json!({"templateID":snap["id"],"timeout":timeout});
    let mut results = futures_util::future::join_all((0..count).map(|_| async {
        match catalog::create(st, u, &args, None, &c.rid).await {
            Ok(v) => json!({"id":v["sandboxID"]}),
            Err(e) => json!({"error":e}),
        }
    }))
    .await;
    let restored = started.elapsed().as_millis();
    // 并发争抢最后的名额时，仍按成功在前、错误在后的顺序持久化，重试保留原顺序。
    results.sort_by_key(|item| item.get("error").is_some());
    let outcomes = V::Array(results);
    if let Some(op) = operation {
        sqlx::query("UPDATE forks SET outcomes=$3 WHERE team=$1 AND operation=$2")
            .bind(&u.team)
            .bind(op)
            .bind(&outcomes)
            .execute(&st.db)
            .await?;
    }
    // 清理异常不推翻已成功的分支。临时快照具有独立 TTL，由节点后台回收。
    if let Err(e) = delete_snapshot(c, &snap).await {
        tracing::warn!(
            rid = c.rid,
            reason = e.reason,
            "fork snapshot cleanup deferred"
        );
    }
    let mut response = fork_response(c, outcomes).await?;
    // 仅计真实执行的分叉，幂等回放不伪造计时。restore 是整批分支的墙钟耗时。
    let timing = format!(
        "capture;dur={captured}, restore;dur={}, finalize;dur={}",
        restored - captured,
        started.elapsed().as_millis() - restored
    );
    if let Ok(value) = HeaderValue::from_str(&timing) {
        response.headers_mut().insert("server-timing", value);
    }
    Ok(response)
}
async fn fork_response(c: &Call, mut outcomes: V) -> Result<Response> {
    // 同时刷新各分支的状态和访问令牌，保留原有结果次序和逐项权限检查。
    let rows = outcomes.as_array_mut().ok_or_else(Fault::busy)?;
    futures_util::future::try_join_all(rows.iter_mut().map(|row| async move {
        if let Some(id) = row["id"].as_str() {
            *row = match c.st.get(&c.user.team, id).await {
                Ok(s) => {
                    c.user.check_env(&s.cfg)?;
                    json!({"sandbox":with_tokens(&c.st,&c.user,s.detail(false)).await?})
                }
                Err(e) if e.code == 404 => json!({"sandboxID":id,"error":e}),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }))
    .await?;
    Ok(created(outcomes))
}
pub fn cell(b: &V) -> Result<V> {
    let code = b["code"]
        .as_str()
        .filter(|s| s.len() <= 65536)
        .ok_or_else(|| Fault::bad("代码上限为 64 KiB"))?;
    let seconds = b["seconds"].as_f64().unwrap_or(60.);
    if (!b["seconds"].is_null() && !b["seconds"].is_number()) || !(0.1..=600.).contains(&seconds) {
        return Err(Fault::bad("运行时间需在 0.1 到 600 秒之间"));
    }
    if !b["context_id"].is_null() && (!b["context_id"].is_string() || !b["language"].is_null()) {
        return Err(Fault::bad("请指定一个合法的上下文或语言"));
    }
    let language = b["language"].as_str().unwrap_or("python");
    if (!b["language"].is_null() && !b["language"].is_string())
        || !matches!(
            language,
            "python" | "python3" | "js" | "javascript" | "ts" | "typescript" | "bash"
        )
    {
        return Err(Fault::bad("不支持的代码语言"));
    }
    Ok(
        json!({"op":"code","language":language,"context_id":b["context_id"],"code":code,
              "seconds":seconds,"env_vars":catalog::envs(&b["env_vars"])?}),
    )
}
async fn snapshot_team(c: &Call) -> Result<String> {
    Ok(sqlx::query_scalar("SELECT name FROM teams WHERE id=$1")
        .bind(&c.user.team)
        .fetch_one(&c.st.db)
        .await?)
}

fn snapshot_local(team: &str, value: &str) -> Result<String> {
    if team.is_empty() || team.contains(['/', ':']) {
        return Err(Fault::bad("工作区名称无法用于快照全名"));
    }
    let local = match value.split_once('/') {
        Some((prefix, name)) if prefix.eq_ignore_ascii_case(team) => name,
        Some(_) => return Err(Fault::absent()),
        None => value,
    };
    crate::storage::snapshot_name(local)
}

fn snapshot_path(team: &str, tag: &str) -> Result<String> {
    // SDK 将工作区分隔符编码在单个路径段中，解码后再核对归属。
    let decoded = url::form_urlencoded::parse(format!("name={tag}").as_bytes())
        .next()
        .unwrap()
        .1
        .into_owned();
    if decoded.contains('/') {
        snapshot_local(team, &decoded)
    } else {
        Ok(decoded)
    }
}

fn snapshot(mut obj: V, team: &str) -> V {
    obj["snapshotID"] = obj["id"].clone();
    obj["names"] = if obj["anonymous"] == true {
        json!([])
    } else {
        json!([format!(
            "{team}/{}",
            obj["name"].as_str().unwrap_or_default()
        )])
    };
    public(obj)
}
pub(crate) async fn delete_snapshot(c: &Call, item: &V) -> Result<()> {
    c.job(item["id"].as_str().unwrap(), "delete_snapshot", V::Null)
        .on_node(&c.st, item["node"].as_str().unwrap())
        .await?;
    Ok(())
}
pub fn pagination(c: &Call) -> Result<(i64, i64)> {
    let parse = |k, default: i64| {
        if c.q(k).is_empty() {
            Ok(default)
        } else {
            c.q(k)
                .parse::<i64>()
                .map_err(|_| Fault::bad("分页参数无效"))
        }
    };
    let pair = (parse("nextToken", 0)?, parse("limit", 100)?);
    if !(0..=10000000).contains(&pair.0) || !(1..=1000).contains(&pair.1) {
        return Err(Fault::bad("分页范围无效"));
    }
    Ok(pair)
}
fn page(mut items: Vec<V>, offset: i64, limit: i64) -> Response {
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let mut r = ok(json!(items));
    if more {
        r.headers_mut().insert(
            "x-next-token",
            HeaderValue::from_str(&(offset + limit).to_string()).unwrap(),
        );
    }
    r
}
pub(crate) fn frame(v: V, flag: u8) -> Bytes {
    let raw = v.to_string().into_bytes();
    let mut data = Vec::with_capacity(raw.len() + 5);
    data.push(flag);
    data.extend_from_slice(&(raw.len() as u32).to_be_bytes());
    data.extend(raw);
    Bytes::from(data)
}
pub(crate) fn unframe(data: &Bytes) -> Result<V> {
    if data.len() < 5
        || data[0] != 0
        || u32::from_be_bytes(data[1..5].try_into().unwrap()) as usize != data.len() - 5
    {
        return Err(Fault::bad("无效的 Connect 帧"));
    }
    Ok(serde_json::from_slice(&data[5..])?)
}
fn first_command(c: &Call, proc: &V) -> Result<V> {
    if !c.user.allows(crate::key_scope::Action::Execute) {
        return Err(Fault::denied());
    }
    if c.headers.contains_key("idempotency-key") {
        return Err(Fault::bad("首命令不支持幂等重放"));
    }
    let ms = match proc.get("timeoutMs") {
        None => 30000,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=30000).contains(n))
            .ok_or_else(|| Fault::bad("首命令超时需在 1 到 30000 毫秒之间"))?,
    };
    let mut task = command(proc, false, ms as f64 / 1000.)?;
    task["op"] = json!("command");
    Ok(task)
}

pub fn command(proc: &V, stdin: bool, seconds: f64) -> Result<V> {
    let cmd = proc["cmd"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(|| Fault::bad("需要可执行命令"))?;
    let mut argv = vec![cmd.to_owned()];
    if let Some(args) = proc.get("args") {
        argv.extend(serde_json::from_value::<Vec<String>>(args.clone())?);
    }
    if argv.len() > 64 || argv.iter().any(|s| s.len() > 65536 || s.contains('\0')) {
        return Err(Fault::bad("命令参数超出限制"));
    }
    let cwd = proc["cwd"].as_str().unwrap_or("/home/user");
    Ok(
        json!({"op":"spawn","argv":argv,"env":catalog::envs(&proc["envs"])?,"cwd":cwd,"stdin":stdin,"seconds":seconds}),
    )
}

pub(crate) fn process_key(st: &Store, s: &Session, pid: i64) -> String {
    st.key(&format!(
        "stream:{}:{}:{}:{}",
        s.team, s.id, s.generation, pid
    ))
}

async fn process(c: &Call, op: &str) -> Result<Response> {
    let stream = matches!(op, "Start" | "Connect");
    let b = if stream { unframe(&c.raw)? } else { c.body()? };
    let proc = &b["process"];
    let pid = proc["pid"].as_i64().unwrap_or(0);
    if !stream {
        match op {
            "List" => {
                let list = c
                    .job(&c.sid, "observe", json!({"op":"processes"}))
                    .route(&c.st)
                    .await?;
                let rows = list["processes"]
                    .as_array()
                    .ok_or_else(Fault::busy)?
                    .iter()
                    .filter(|p| p["running"] == true)
                    .map(|p| json!({"pid":p["pid"],"config":p["config"]}))
                    .collect::<Vec<_>>();
                return Ok(ok(json!({"processes":rows})));
            }
            "SendSignal" => {
                let sig = match b["signal"].as_str() {
                    Some("SIGNAL_SIGKILL") => 9,
                    Some("SIGNAL_SIGTERM") => 15,
                    _ => return Err(Fault::bad("不支持的进程信号")),
                };
                c.guest(json!({"op":"signal","pid":pid,"signal":sig}))
                    .await?;
            }
            "Update" => {
                let size = &b["pty"]["size"];
                c.guest(
                    json!({"op":"resize_pty","pid":pid,"rows":size["rows"],"cols":size["cols"]}),
                )
                .await?;
            }
            "SendInput" | "CloseStdin" => {
                c.guest(json!({"op":"input","pid":pid,"data":b["input"]["stdin"].as_str().or_else(||b["input"]["pty"].as_str()).unwrap_or(""),"close":op=="CloseStdin"})).await?;
            }
            _ => return Err(Fault::absent()),
        }
        return Ok(ok(json!({})));
    }
    let mut pty = !b["pty"].is_null();
    // Connect 协议允许省略截止时间。0 表示随沙箱寿命运行，不能静默套用额外的 60 秒上限。
    let timeout = match header(&c.headers, "connect-timeout-ms") {
        "" | "0" => 0.,
        raw => {
            raw.parse::<u64>()
                .map_err(|_| Fault::bad("命令超时应为毫秒整数"))?
                .min(604800000) as f64
                / 1000.
        }
    };
    let mut first_chunk = None;
    let pid = if op == "Start" {
        let mut cmd = command(proc, pty || b["stdin"] == true, timeout)?;
        if pty {
            cmd["pty"] = b["pty"]["size"].clone();
        }
        if timeout > 0. {
            cmd["_deadline"] = json!(c.arrived + timeout);
            cmd["limitExecution"] = json!(true);
        }
        if !pty && b["stdin"] != true {
            cmd["firstChunk"] = json!(true);
        }
        let mut p = c.guest(cmd).await?;
        // 旧镜像只返回 PID，沿用原有观察请求。新镜像的首块也走相同的帧和游标逻辑。
        if p["firstChunk"].is_object() {
            first_chunk = Some(p["firstChunk"].take());
        }
        p["pid"]
            .as_i64()
            .ok_or_else(|| Fault::worker("启动命令失败"))?
    } else {
        // 观察不能触发自动唤醒。即使缓存命中，也先核对租户、运行代次、睡眠状态和租期。
        let s = c.st.get(&c.user.team, &c.sid).await?;
        if s.state != "running" || s.light_sleep || s.deadline <= now() {
            return Err(Fault::conflict("实例当前不可订阅"));
        }
        let known = redis::cmd("GET")
            .arg(process_key(&c.st, &s, pid))
            .query_async::<Option<bool>>(&mut c.st.redis.clone())
            .await
            .ok()
            .flatten();
        pty = if let Some(tty) = known {
            tty
        } else {
            let list = c
                .job(&c.sid, "observe", json!({"op":"processes"}))
                .route(&c.st)
                .await?;
            let process = list["processes"]
                .as_array()
                .and_then(|l| l.iter().find(|r| r["pid"] == pid))
                .ok_or_else(Fault::absent)?;
            process["pty"] == true
        };
        pid
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, Infallible>>(16);
    let mut task = c.job(
        &c.sid,
        "observe",
        json!({"op":"logs","pid":pid, "stdoutOffset":0,"stderrOffset":0}),
    );
    let st = c.st.clone();
    let reader_deadline = if op == "Connect" && timeout > 0. {
        Some(c.arrived + timeout)
    } else {
        None
    };
    // Start 必须先发 PID，等待命令退出期间其他请求仍能输入和终止进程。
    // PTY、标准输入和重连读者维持交互频率。普通命令收到首次输出后才允许退避，
    // 避免大量空闲流每秒反复跨控制面、数据库和 runsc 查询同一游标。
    let ordinary = op == "Start" && !pty && b["stdin"] != true;
    let mut poll_ms = if ordinary { 5 } else { 120 };
    let mut last_output = None;
    let (completed, terminal) = tokio::sync::watch::channel(None);
    tokio::spawn(crate::trace::scope(crate::trace::current(), async move {
        if tx
            .send(Ok(frame(json!({"event":{"start":{"pid":pid}}}), 0)))
            .await
            .is_err()
        {
            return;
        }
        let exit = loop {
            if tx.is_closed() {
                return;
            }
            // 重连只拥有读取者期限，超时不允许中断其他读者或原始任务。
            if reader_deadline.is_some_and(|t| now() >= t) {
                completed.send_replace(Some(("reader_timeout", None)));
                let _=tx.send(Ok(frame(json!({"error":{"code":"deadline_exceeded","message":"读取期限已到，原任务未被终止"}}),2))).await;
                return;
            }
            let initial = first_chunk.is_some();
            let result = match first_chunk.take() {
                Some(chunk) => Ok(chunk),
                None => task.route(&st).await,
            };
            let Ok(reply) = result else {
                completed.send_replace(Some(("unknown", None)));
                // 观察通道中断时没有进程退出证据。返回 Connect 流错误，避免同真实退出码混淆。
                let _=tx.send(Ok(frame(json!({"error":{"code":"unavailable","message":"读取中断，请核对实例和进程状态后重连"}}),2))).await;
                return;
            };
            if reply["truncated"] == true {
                // SDK 没有日志游标字段，普通命令的 stdout 保持二进制原样，缺口写入诊断通道。
                let name = if pty { "pty" } else { "stderr" };
                let note =
                    B64.encode("\r\n[OpenSandbox] 早期输出超出保留窗口，以下为可用内容。\r\n");
                if tx
                    .send(Ok(frame(json!({"event":{"data":{(name):note}}}), 0)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            task.args["stdoutOffset"] = reply["nextStdout"].clone();
            task.args["stderrOffset"] = reply["nextStderr"].clone();
            for name in ["stdout", "stderr"] {
                if let Some(s) = reply[name].as_str().filter(|s| !s.is_empty()) {
                    if ordinary {
                        last_output = Some(std::time::Instant::now());
                    }
                    let name = if pty && name == "stdout" { "pty" } else { name };
                    let frame = frame(json!({"event":{"data":{(name):s}}}), 0);
                    if tx.send(Ok(frame)).await.is_err() {
                        return;
                    }
                }
            }
            if let Some(code) = reply["exitCode"].as_i64() {
                let outcome = match reply["exitCause"].as_str() {
                    Some("timeout") => "timeout",
                    Some("cancelled") => "cancelled",
                    _ if code == 0 => "success",
                    _ => "failed",
                };
                completed.send_replace(Some((outcome, Some(code))));
                break code;
            }
            if !initial {
                let quiet = last_output.is_some_and(|at| at.elapsed() >= Duration::from_secs(2));
                let wait = if quiet { 480 } else { poll_ms };
                tokio::time::sleep(Duration::from_millis(wait)).await;
                poll_ms = (poll_ms * 4).min(120);
            }
        };
        let _ = tx
            .send(Ok(frame(json!({"event":{"end":{"exitCode":exit}}}), 0)))
            .await;
        let _ = tx.send(Ok(frame(json!({}), 2))).await;
    }));
    let mut response = bytes(
        "application/connect+json",
        Body::from_stream(ReceiverStream::new(rx)),
    );
    response
        .extensions_mut()
        .insert(crate::trace::Process { pid, terminal });
    Ok(response)
}

pub async fn summary(st: &Store, team: &str) -> Result<V> {
    let data:V=sqlx::query_scalar("SELECT jsonb_build_object('active',count(*) FILTER (WHERE active),
        'paused',count(*) FILTER (WHERE state='paused'),'failed',count(*) FILTER (WHERE state='failed'),
        'snapshotBytes',coalesce(sum((doc->>'size')::bigint),0),'calls',coalesce(sum((doc->>'calls')::bigint),0),
        'computeSeconds',coalesce(sum((doc->>'elapsed')::float8+CASE WHEN (doc->>'metered')::float8>0
        THEN $2::float8-(doc->>'metered')::float8 ELSE 0 END),0)) FROM sessions WHERE team=$1")
        .bind(team).bind(now()).fetch_one(&st.db).await?;
    Ok(data)
}
async fn usage(c: &Call, metrics: bool) -> Result<Response> {
    let data = summary(&c.st, &c.user.team).await?;
    if metrics {
        let mut out = String::new();
        for (name, key) in [
            ("active", "active"),
            ("paused", "paused"),
            ("failed", "failed"),
            ("compute_seconds", "computeSeconds"),
            ("snapshot_bytes", "snapshotBytes"),
            ("calls", "calls"),
        ] {
            out.push_str(&format!(
                "# TYPE opensandbox_{name} gauge\nopensandbox_{name} {}\n",
                data[key]
            ));
        }
        return Ok(out.into_response());
    }
    let rows = c.st.list(Some(&c.user.team), None).await?;
    let events: Vec<V> = sqlx::query_scalar(
        "SELECT to_jsonb(e) FROM events e WHERE team=$1 ORDER BY seq DESC LIMIT 50",
    )
    .bind(&c.user.team)
    .fetch_all(&c.st.db)
    .await?;
    let q = crate::quota::summary(&c.st, &c.user.account).await?;
    Ok(ok(
        json!({"sessions":rows.iter().map(|s|s.detail(false)).collect::<Vec<_>>(),"usage":data,
        "time":now(),"limits":q["limits"],"events":events}),
    ))
}
