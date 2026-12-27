//! 用同一条会话记录表示创建结果，避免操作表与资源表在异常退出时分叉。
use crate::{
    auth::header,
    catalog,
    gateway::{Call, ok},
    model::*,
    pools,
    scheduler::{self, Created},
    store::Store,
};
use axum::{
    http::{HeaderValue, StatusCode},
    response::Response,
};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;

pub async fn capabilities(c: &Call) -> Result<Response> {
    let placement = crate::placement::describe(&c.st, &c.user).await?;
    Ok(ok(
        json!({"apiVersion":"v2","placement":placement,"sandbox":{
        "create":{"firstCommand":{"maxTimeoutMs":30000,"syncOnly":true},"idempotencyKey":"Idempotency-Key","async":"Prefer: respond-async","operation":"/operations/{operationID}","cancel":"pending"},
        "visibility":["workspace","private"],
        "page":{"next":"x-next-token","order":["created:desc","sandboxID:asc"],"max":1000},
        "metadata":{"replace":"PATCH","precondition":"expectedRevision","maxPairs":16},
        "lifecycle":{"pause":"full","pauseModes":["full","filesystem","light"],"leaseSeconds":[1,604800],"idleSeconds":[1,604800],"lightSleepAfterSeconds":[0,604799],"pausedRetentionSeconds":[1,604800],"renewOnActivitySeconds":[0,604800],"maxLifetimeSeconds":[0,2592000],"activity":"GET /sandboxes/{sandboxID}/activity"},
        "resize":["cpuCount","memoryMB","diskSizeMB"],"internetAccess":false,"egress":{"mode":"http-proxy","updateNetwork":true,"headerInjection":true,"defaultAllow":false}},
        "errors":{"requestID":"x-request-id","fields":["code","reason","message","metric"],"retry":["busy","capacity"]}}),
    ))
}
pub fn wants_async(c: &Call) -> bool {
    header(&c.headers, "prefer")
        .split(',')
        .any(|p| p.trim().eq_ignore_ascii_case("respond-async"))
}
fn receipt(s: &Session, cancel: bool, accepted: bool) -> Response {
    let state = match s.state.as_str() {
        "deleted" if cancel => "cancelled",
        "failed" if cancel && s.generation == 0 => "cancelled",
        _ if cancel => "cancelling",
        "starting" => "pending",
        "interrupted" if s.generation == 0 => "unknown",
        _ if s.generation > 0 => "succeeded",
        _ => "failed",
    };
    // 操作只返回结果和资源引用。每次显式连接时再检查权限并签发临时访问令牌。
    let op = format!("op-{}", s.id);
    let mut reply = ok(
        json!({"operationID":op,"type":"create","status":state,"sandboxID":s.id,"sandboxState":s.state,"createdAt":iso(s.created),"revision":s.revision}),
    );
    if accepted {
        *reply.status_mut() = StatusCode::ACCEPTED;
        reply.headers_mut().insert(
            "location",
            HeaderValue::from_str(&format!("/operations/{op}")).unwrap(),
        );
    }
    if matches!(state, "pending" | "cancelling") {
        reply
            .headers_mut()
            .insert("retry-after", HeaderValue::from_static("1"));
    }
    reply
}
pub async fn submit(c: &Call, lease: Option<crate::quota::Permit>) -> Result<Response> {
    let key = c
        .idempotency()
        .filter(|v| !v.is_empty() && v.len() <= 128)
        .ok_or_else(|| Fault::bad("异步创建需要 1 到 128 字节的 Idempotency-Key"))?;
    let b = c.body()?;
    if b.get("firstCommand").is_some() {
        return Err(Fault::bad("异步创建不支持首命令"));
    }
    let cfg = catalog::resolve(&c.st, &c.user, &b).await?;
    let started = scheduler::allocate(&c.st, &c.user, cfg, Some(key), &b, &c.rid).await?;
    let s = match &started {
        Created::Retry(s) => return operation(c, &format!("op-{}", s.id)).await,
        Created::New(s, _) => s,
    };
    let reply = receipt(s, false, true);
    let (st, u, rid) = (c.st.clone(), c.user.clone(), c.rid.clone());
    tokio::spawn(async move {
        // 入口断开不应取消已交付的调度。失联时由 Worker 扫描持久意图，禁止盲目重发初始化命令。
        if let Err(e) = catalog::finish(&st, &u, started, &rid).await {
            tracing::warn!(request_id=%rid,reason=%e.reason,"async create did not return ready");
        }
        if let Some(permit) = lease {
            permit.release().await;
        }
    });
    Ok(reply)
}
pub async fn operation(c: &Call, op: &str) -> Result<Response> {
    let sid = op
        .strip_prefix("op-")
        .filter(|s| s.starts_with("rl-") && safe_id(s))
        .ok_or_else(Fault::absent)?;
    let cancel = c.method == "DELETE";
    let mut tx = c.st.db.begin().await?;
    let read = if cancel {
        "SELECT doc,cancel_requested FROM sessions WHERE id=$1 AND team=$2 AND idem IS NOT NULL FOR UPDATE"
    } else {
        "SELECT doc,cancel_requested FROM sessions WHERE id=$1 AND team=$2 AND idem IS NOT NULL"
    };
    let (doc, requested): (V, bool) = sqlx::query_as(read)
        .bind(sid)
        .bind(&c.user.team)
        .fetch_one(&mut *tx)
        .await?;
    let s: Session = serde_json::from_value(doc)?;
    c.user.check_instance(&s)?;
    if cancel && !requested {
        if s.state != "starting" {
            return Err(Fault::conflict("创建已结束，取消不能删除正在使用的实例"));
        }
        // 与 Worker 首次提交 running 串行。先记意图和事件，再由持有实例锁的 Worker 执行清理。
        sqlx::query("UPDATE sessions SET cancel_requested=true WHERE id=$1 AND team=$2")
            .bind(&s.id)
            .bind(&s.team)
            .execute(&mut *tx)
            .await?;
        Store::event(&mut tx, &s, "cancel_requested", &c.rid, 0).await?;
    }
    tx.commit().await?;
    Ok(receipt(&s, requested || cancel, cancel && !requested))
}
pub async fn list(c: &Call) -> Result<Response> {
    let user = &c.user;
    let state = if c.q("state").is_empty() {
        "running,paused"
    } else {
        c.q("state")
    };
    let mut states: Vec<&str> = state
        .split(',')
        .filter(|s| matches!(*s, "running" | "paused"))
        .collect();
    states.sort_unstable();
    states.dedup();
    let filters: BTreeMap<String, String> = url::form_urlencoded::parse(c.q("metadata").as_bytes())
        .into_owned()
        .collect();
    let template = c.q("template");
    let token = c.q("nextToken");
    let limit = if c.q("limit").is_empty() {
        100
    } else {
        c.q("limit").parse::<i64>().unwrap_or_default()
    };
    if !(1..=1000).contains(&limit) || token.len() > 512 {
        return Err(Fault::bad("分页范围无效"));
    }
    let mut offset = 0;
    let mut created = None;
    let mut sid = String::new();
    // 绑定租户和筛选条件。用 PG 原始时间位与稳定 ID 定位，页首新插入的行不会挤掉下页结果。
    let scope = format!(
        "sessions-page:{}",
        digest(
            json!([
                user.team,
                user.subject(),
                user.resource_scope(),
                states,
                filters,
                template
            ])
            .to_string()
        )
    );
    let invalid = || Fault::bad("分页令牌无效或筛选条件已改变");
    if let Some(cursor) = token.strip_prefix("p1-") {
        let raw = hex::decode(cursor).map_err(|_| invalid())?;
        let pos = pools::open(&c.st, &scope, &raw).map_err(|_| invalid())?;
        let (bits, id): (u64, String) = serde_json::from_str(&pos).map_err(|_| invalid())?;
        created = Some(f64::from_bits(bits));
        sid = id;
    } else if !token.is_empty() {
        // 接受旧客户端已缓存的页偏移，仅签发新的游标。
        offset = token
            .parse::<i64>()
            .ok()
            .filter(|n| (0..=10000000).contains(n))
            .ok_or_else(invalid)?;
    }
    let mut rows: Vec<(f64, String, V)> = sqlx::query_as(
        "SELECT created,id,doc FROM sessions WHERE team=$1 AND state<>'deleted'
        AND (state=ANY($2) OR (state='resizing' AND doc->'cfg'->>'autoscaling' IS NOT NULL AND 'running'=ANY($2)))
        AND coalesce(doc->'cfg'->>'exclusive','') IN ('',$9) AND doc->'cfg'->>'warm' IS NULL
        AND ($10::text IS NULL OR id=$10) AND ($11::text IS NULL OR template=$11)
        AND doc->'cfg'->'meta' @> $3::jsonb AND ($4='' OR template=$4)
        AND ($6::float8 IS NULL OR created<$6 OR (created=$6 AND id>$7))
        ORDER BY created DESC,id LIMIT $5 OFFSET $8",
    )
    .bind(&user.team)
    .bind(states)
    .bind(json!(filters))
    .bind(template)
    .bind(limit + 1)
    .bind(created)
    .bind(sid)
    .bind(offset)
    .bind(user.subject())
    .bind(user.resource_scope().0)
    .bind(user.resource_scope().1)
    .fetch_all(&c.st.db)
    .await?;
    let next = if rows.len() > limit as usize {
        rows.pop();
        let (ts, id, _) = rows.last().unwrap();
        let raw = pools::seal(&c.st, &scope, &json!([ts.to_bits(), id]).to_string())?;
        Some(format!("p1-{}", hex::encode(raw)))
    } else {
        None
    };
    let items = rows
        .into_iter()
        .map(|(_, _, v)| Ok(serde_json::from_value::<Session>(v)?.sdk_detail()))
        .collect::<Result<Vec<_>>>()?;
    let mut reply = ok(json!(items));
    if let Some(n) = next {
        reply
            .headers_mut()
            .insert("x-next-token", HeaderValue::from_str(&n).unwrap());
    }
    Ok(reply)
}
