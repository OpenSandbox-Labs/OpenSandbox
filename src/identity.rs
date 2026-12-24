use crate::{model::*, quota, store::*};
use serde_json::{Value as V, json};

pub async fn profile(st: &Store, u: &User) -> Result<V> {
    let account: V =
        sqlx::query_scalar("SELECT to_jsonb(a)-'password'-'epoch' FROM accounts a WHERE id=$1")
            .bind(&u.account)
            .fetch_one(&st.db)
            .await?;
    let (email, teams, invitations) = crate::workspace::profile(st, u).await?;
    let mut account = account;
    if !u.owner() {
        account = json!({"id":u.account,"title":account["title"],"blocked":account["blocked"]})
    }
    // 租户仅看到获授权的池和公开执行方式，挂载表单可据此区分共享和独占约束。
    let pools:Vec<V>=crate::pools::overview(st).await?.into_iter()
        .filter(|p|crate::placement::allowed(p,&u.account))
        .map(|p|json!({"id":p["id"],"name":p["name"],"mode":p["mode"],"execution":p["execution"],"available":p["admission"]=="ready"}))
        .collect();
    let engine = crate::resize::autoscaling_engine();
    // 仅公开与能力查询一致的地域，集群、命名空间和执行进程身份仍限定在运维接口。
    Ok(
        json!({"account":account,"teams":teams,"team":u.team,"email":email,"invitations":invitations,"access":u.access,"actor":u.actor,"role":u.role,"pools":pools,"vpaEnabled":engine.is_some(),"autoscalingEngine":engine,"region":crate::placement::region()}),
    )
}

pub async fn accounts(st: &Store) -> Result<V> {
    let rows:Vec<V>=sqlx::query_scalar("SELECT (to_jsonb(a)-'password'-'epoch')||jsonb_build_object(
        'teams',(SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY created),'[]'::jsonb) FROM teams t WHERE t.account=a.id),
        'active',(SELECT count(*) FROM sessions WHERE account=a.id AND active),
        'sessions',(SELECT count(*) FROM sessions WHERE account=a.id AND state<>'deleted'),
        'pending',(SELECT count(*) FROM applications WHERE account=a.id AND status='pending'),
        'rejections',(SELECT count(*) FROM requests WHERE account=a.id AND ts>$1 AND status=429))
        FROM accounts a ORDER BY a.created DESC LIMIT 1000").bind(now()-86400.).fetch_all(&st.db).await?;
    Ok(json!(rows))
}

pub async fn create_account(st: &Store, u: &User, b: &V, rid: &str) -> Result<V> {
    u.root()?;
    let email = crate::mailer::email(b)?;
    let (aid, team) =
        crate::workspace::personal(st, &email, Some((u, label(b, "title", 48)?)), rid).await?;
    Ok(json!({"account":aid,"team":team,"email":email}))
}

pub async fn set_account(st: &Store, u: &User, aid: &str, b: &V, rid: &str) -> Result<V> {
    let reason = label(b, "reason", 300)?;
    let op = label(b, "action", 32)?;
    if matches!(op, "block" | "unblock") {
        u.operator()?;
    } else {
        u.root()?;
    }
    let reply = json!({"id":aid});
    let mut tx = st.db.begin().await?;
    quota::account_lock(&mut tx, aid, false).await?;
    match op {
        "disable" | "enable" => {
            sqlx::query("UPDATE accounts SET enabled=$2,epoch=epoch+1 WHERE id=$1")
                .bind(aid)
                .bind(op == "enable")
                .execute(&mut *tx)
                .await?;
        }
        "block" | "unblock" => {
            sqlx::query("UPDATE accounts SET blocked=$2 WHERE id=$1")
                .bind(aid)
                .bind(op == "block")
                .execute(&mut *tx)
                .await?;
        }
        "revoke" => {
            sqlx::query("UPDATE accounts SET epoch=epoch+1 WHERE id=$1")
                .bind(aid)
                .execute(&mut *tx)
                .await?;
        }
        _ => return Err(Fault::bad("账号操作无效")),
    }
    audit_tx(&mut tx, u, &format!("account.{op}"), aid, reason, rid).await?;
    tx.commit().await?;
    Ok(reply)
}

pub async fn team(st: &Store, u: &User, b: &V, uid: Option<&str>, rid: &str) -> Result<V> {
    let title = label(b, "name", 48)?;
    let plan = match b["plan"].as_str() {
        Some("balanced") => "balanced",
        _ => "performance",
    };
    let mut tx = st.db.begin().await?;
    let item: V = if let Some(key) = uid {
        sqlx::query_scalar("UPDATE teams AS t SET name=$1,plan=$2 WHERE id=$3 AND account=$4 RETURNING to_jsonb(t)")
            .bind(title).bind(plan).bind(key).bind(&u.account).fetch_one(&mut *tx).await?
    } else {
        quota::resource(&mut tx, &u.account, "team", 0).await?;
        sqlx::query_scalar(
            "INSERT INTO teams AS t VALUES($1,$2,$3,$4,true,$5) RETURNING to_jsonb(t)",
        )
        .bind(id("team"))
        .bind(&u.account)
        .bind(title)
        .bind(plan)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?
    };
    audit_tx(
        &mut tx,
        u,
        if uid.is_some() {
            "team.update"
        } else {
            "team.create"
        },
        item["id"].as_str().unwrap(),
        title,
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(item)
}

pub async fn defaults(st: &Store, u: &User, b: &V, rid: &str) -> Result<V> {
    u.root()?;
    let reason = label(b, "reason", 300)?;
    let limits = b["limits"]
        .as_object()
        .ok_or_else(|| Fault::bad("缺少额度"))?;
    for (k, v) in limits {
        quota::validate(k, v)?;
    }
    let mut tx = st.db.begin().await?;
    let prior: V = sqlx::query_scalar("SELECT data FROM settings WHERE name='quotas' FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let next = merge(prior.clone(), b["limits"].clone());
    // 默认值只用于新账号。不能静默收回已分配给既有账号的资源。
    sqlx::query("UPDATE settings SET data=$1 WHERE name='quotas'")
        .bind(&next)
        .execute(&mut *tx)
        .await?;
    audit_tx(
        &mut tx,
        u,
        "quota.defaults",
        "new-accounts",
        &format!("{reason} · {prior} → {next}"),
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(next)
}
