//! 一个邮箱对应一个个人账号。工作区授权只修改本次请求的资源与计量归属。
use crate::{auth, gateway::Call, mailer, model::*, store::*};
use serde_json::{Value as V, json};

pub async fn personal(
    st: &Store,
    email: &str,
    provision: Option<(&User, &str)>,
    rid: &str,
) -> Result<(String, String)> {
    let mut tx = st.db.begin().await?;
    let result = personal_tx(&mut tx, email, provision, rid).await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn personal_tx(
    tx: &mut Tx<'_>,
    email: &str,
    provision: Option<(&User, &str)>,
    rid: &str,
) -> Result<(String, String)> {
    // 多副本首登与管理员预开通可能并发，额度和初始工作区必须只生成一次。
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,37))")
        .bind(email)
        .execute(&mut **tx)
        .await?;
    let prior: Option<(String, String)> = sqlx::query_as(
        "SELECT a.id,t.id FROM accounts a JOIN teams t ON a.id=t.account
        WHERE a.login=$1 ORDER BY t.created,t.id LIMIT 1",
    )
    .bind(email)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(row) = prior {
        if provision.is_some() {
            return Err(Fault::conflict("邮箱对应的账号已经存在"));
        }

        return Ok(row);
    }
    let aid = id("acct");
    let team = id("team");
    let title = provision.map(|o| o.1).unwrap_or("个人工作区");
    sqlx::query(
        "INSERT INTO accounts(id,login,title,limits,created)
        VALUES($1,$2,$3,(SELECT data FROM settings WHERE name='quotas'),$4)",
    )
    .bind(&aid)
    .bind(email)
    .bind(title)
    .bind(now())
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO teams VALUES($1,$2,$3,'performance',true,$4)")
        .bind(&team)
        .bind(&aid)
        .bind(title)
        .bind(now())
        .execute(&mut **tx)
        .await?;
    let personal = User {
        account: aid.clone(),
        team: team.clone(),
        actor: aid.clone(),
        role: "tenant".into(),
        ..Default::default()
    };
    let actor = provision.map_or(&personal, |v| v.0);
    audit_tx(
        tx,
        actor,
        "account.create",
        &aid,
        "开通个人账号和初始工作区",
        rid,
    )
    .await?;

    Ok((aid, team))
}

pub async fn scope_session(
    st: &Store,
    origin: User,
    selected: &str,
    session_id: &str,
) -> Result<User> {
    if origin.role != "tenant" {
        return Err(Fault::denied());
    }
    let team = if selected.is_empty() {
        &origin.team
    } else {
        selected
    };
    let mut u = auth::user(st, team, &origin.actor, "tenant")
        .await
        .map_err(|e| if e.code == 401 { Fault::absent() } else { e })?;
    if origin.account == u.account {
        if u.epoch != origin.epoch {
            return Err(Fault::login());
        }
        u.access = "owner".into();
    } else {
        // 检查主账号和被授权空间的实时权限。撤销、降级或重新加入后，旧导出令牌均不可复用。
        let grant: Option<(String, String)> = sqlx::query_as(
            "SELECT m.role,concat(m.id,'-',m.revision)
            FROM workspace_members m JOIN accounts a ON m.email=a.login
            WHERE a.id=$1 AND a.enabled AND a.epoch=$2 AND m.team=$3 AND m.accepted IS NOT NULL",
        )
        .bind(&origin.account)
        .bind(origin.epoch)
        .bind(team)
        .fetch_optional(&st.db)
        .await?;
        (u.access, u.grant) =
            grant.ok_or_else(|| Fault::new(404, "workspace", "工作区不存在或访问已撤销"))?;
    }
    u.principal = origin.account;
    u.principal_epoch = origin.epoch;
    u.session_id = session_id.into();
    Ok(u)
}

pub async fn authorize(c: &Call) -> Result<()> {
    let u = &c.user;
    crate::key_scope::authorize(c)?;
    // 对已有实例做同样的检查，包含工具、连接、分支、命令日志和数据面入口。
    if !c.sid.is_empty() && !u.admin() {
        let session = c.st.get(&u.team, &c.sid).await?;
        // 未被领取的预热实例不能提前通过数据面访问，领取后按新主体重新鉴权。
        if session.cfg.warm.is_some() || !u.visible(&session.cfg.exclusive) {
            return Err(Fault::absent());
        }
        // 删除开始后，已有令牌也不能继续查询数据面或发起自动唤醒。只允许查看实例元数据和继续释放。
        if session.state == "deleting"
            && !(c.method == "GET" && c.path == format!("/console/sandboxes/{}", c.sid))
            && !(c.method == "DELETE" && c.path == format!("/sandboxes/{}", c.sid))
        {
            return Err(Fault::absent());
        }
        if u.access != "viewer" {
            u.check_instance(&session)?;
        }
    }
    if u.role != "tenant" || u.owner() {
        return Ok(());
    }
    let p = c.path.as_str();
    if c.method == "POST" && p.starts_with("/console/invitations/") {
        return Ok(());
    }
    let read = c.method == "GET";
    if read
        && (matches!(
            p,
            "/console/me"
                | "/console/market"
                | "/console/templates"
                | "/console/snapshots"
                | "/console/volumes"
                | "/console/sandboxes"
                | "/console/images"
                | "/console/artifacts"
                | "/console/monitor"
                | "/console/billing"
                | "/console/events"
                | "/console/requests"
                | "/console/rules"
                | "/console/incidents"
        ) || p.starts_with("/console/sandboxes/")
            || p == format!("/console/teams/{}/quota", u.team))
    {
        return Ok(());
    }
    // 查看者不能通过 E2B 详情取得 envd token。协作者可执行代码，不能签发长期密钥、管理域名或申请账号配额。
    if u.access == "editor"
        && (p == "/capabilities"
            || (read && p == "/console/governance")
            || p.starts_with("/operations/")
            || p.starts_with("/sandboxes")
            || p == "/artifacts"
            || p.starts_with("/artifacts/")
            || p.starts_with("/snapshots")
            || p.starts_with("/console/sandboxes/")
            || p.starts_with("/console/volumes")
            || p.starts_with("/console/templates")
            || p.starts_with("/console/snapshots/")
            || p.starts_with("/console/rules")
            || p.starts_with("/console/incidents/"))
    {
        return Ok(());
    }
    Err(Fault::denied())
}

pub async fn profile(st: &Store, u: &User) -> Result<(String, Vec<V>, Vec<V>)> {
    let email: String = sqlx::query_scalar("SELECT login FROM accounts WHERE id=$1")
        .bind(&u.principal)
        .fetch_one(&st.db)
        .await?;
    let teams: Vec<V> = sqlx::query_scalar(
        "SELECT jsonb_build_object('name',t.name,'id',t.id,'account',t.account,'plan',t.plan,
         'role',CASE WHEN t.account=$1 THEN 'owner' ELSE m.role END,'title',a.title)
        FROM teams t JOIN accounts a ON t.account=a.id LEFT JOIN workspace_members m
        ON m.team=t.id AND m.email=$2 AND m.accepted IS NOT NULL
        WHERE t.enabled AND a.enabled AND (t.account=$1 OR m.id IS NOT NULL)
        ORDER BY (t.account=$1) DESC,t.created,t.id",
    )
    .bind(&u.principal)
    .bind(&email)
    .fetch_all(&st.db)
    .await?;
    let invitations:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',m.id,'team',m.team,'name',t.name,
         'title',a.title,'role',m.role,'created',m.created,'expiresAt',m.created+604800) FROM workspace_members m JOIN teams t ON t.id=m.team
         JOIN accounts a ON t.account=a.id WHERE m.email=$1 AND m.accepted IS NULL AND t.enabled AND a.enabled
         AND m.created+604800>EXTRACT(EPOCH FROM clock_timestamp())
         ORDER BY m.created DESC").bind(&email).fetch_all(&st.db).await?;
    Ok((email, teams, invitations))
}

pub async fn members(c: &Call) -> Result<V> {
    let rows: Vec<V> = sqlx::query_scalar(
        "SELECT to_jsonb(m)||jsonb_build_object('expiresAt',CASE WHEN accepted IS NULL THEN m.created+604800 END,'expired',accepted IS NULL AND m.created+604800<=EXTRACT(EPOCH FROM clock_timestamp())) FROM workspace_members m
         WHERE m.team=$1 ORDER BY m.created DESC",
    )
    .bind(&c.user.team)
    .fetch_all(&c.st.db)
    .await?;
    Ok(json!(rows))
}
fn role(b: &V) -> Result<&str> {
    match b["role"].as_str() {
        Some(v @ ("viewer" | "editor")) => Ok(v),
        _ => Err(Fault::bad("角色应为协作者或只读成员")),
    }
}
pub async fn invite(c: &Call) -> Result<V> {
    let b = c.body()?;
    let addr = mailer::email(&b)?;
    let access = role(&b)?;
    let u = &c.user;
    let mut tx = c.st.db.begin().await?;
    let owner: String = sqlx::query_scalar("SELECT login FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(&u.account)
        .fetch_one(&mut *tx)
        .await?;
    if owner == addr {
        return Err(Fault::conflict("该邮箱已经是工作区所有者"));
    }
    // 过期邀请必须更换 ID。旧通知或两个 API 同时操作不能复活已失效授权。
    sqlx::query(
        "DELETE FROM workspace_members WHERE team=$1 AND accepted IS NULL AND created+604800<=$2",
    )
    .bind(&u.team)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM workspace_members WHERE team=$1")
        .bind(&u.team)
        .fetch_one(&mut *tx)
        .await?;
    if count >= 500 {
        return Err(Fault::quota("members"));
    }
    let mid = id("member");
    let row: Option<V> = sqlx::query_scalar(
        "INSERT INTO workspace_members AS m(id,team,email,role,created)
       VALUES($1,$2,$3,$4,$5) ON CONFLICT(team,email) DO NOTHING RETURNING to_jsonb(m)",
    )
    .bind(&mid)
    .bind(&u.team)
    .bind(&addr)
    .bind(access)
    .bind(now())
    .fetch_optional(&mut *tx)
    .await?;
    let mut out = row.ok_or_else(|| Fault::conflict("此邮箱已经在成员或邀请列表中"))?;
    audit_tx(&mut tx, u, "member.invite", &mid, access, &c.rid).await?;
    tx.commit().await?;
    out["expiresAt"] = json!(out["created"].as_f64().unwrap() + 604800.);
    if b["notify"] == true {
        // 授权意图已经落库。投递失败不触发用户重提邀请，也不能误报已送达。
        out["delivery"] = match remind(c, &mid).await {
            Ok(v) => v,
            Err(e) => json!({"status":"unconfirmed","reason":e.reason,"message":e.message}),
        }
    }
    Ok(out)
}
pub async fn remind(c: &Call, mid: &str) -> Result<V> {
    let u = &c.user;
    if !u.owner() {
        return Err(Fault::denied());
    }
    let (email,until):(String,f64)=sqlx::query_as("SELECT email,created+604800 FROM workspace_members WHERE id=$1 AND team=$2 AND accepted IS NULL AND created+604800>EXTRACT(EPOCH FROM clock_timestamp())")
        .bind(mid).bind(&u.team).fetch_one(&c.st.db).await?;
    let delivery = mailer::invitation(&c.st, &u.team, &email, until).await;
    let mut tx = c.st.db.begin().await?;
    if delivery.is_ok() {
        sqlx::query("UPDATE workspace_members SET notified_at=$1 WHERE id=$2 AND team=$3 AND accepted IS NULL")
            .bind(now()).bind(mid).bind(&u.team).execute(&mut *tx).await?;
    }
    audit_tx(
        &mut tx,
        u,
        "member.notify",
        mid,
        if delivery.is_ok() {
            "smtp_accepted"
        } else {
            "unconfirmed"
        },
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    delivery?;
    Ok(json!({"status":"smtp_accepted","expiresAt":until}))
}
pub async fn update(c: &Call, mid: &str) -> Result<V> {
    let mut tx = c.st.db.begin().await?;
    let (op, r) = if c.method == "DELETE" {
        (
            "member.remove",
            sqlx::query("DELETE FROM workspace_members WHERE id=$1 AND team=$2")
                .bind(mid)
                .bind(&c.user.team)
                .execute(&mut *tx)
                .await?,
        )
    } else {
        (
            "member.role",
            sqlx::query(
                "UPDATE workspace_members SET role=$3,revision=revision+1 WHERE id=$1 AND team=$2 AND (accepted IS NOT NULL OR created+604800>EXTRACT(EPOCH FROM clock_timestamp()))",
            )
            .bind(mid)
            .bind(&c.user.team)
            .bind(role(&c.body()?)?)
            .execute(&mut *tx)
            .await?,
        )
    };
    if r.rows_affected() != 1 {
        return Err(Fault::absent());
    }
    audit_tx(&mut tx, &c.user, op, mid, "工作区授权变更", &c.rid).await?;
    tx.commit().await?;
    Ok(json!({"ok":true}))
}
pub async fn respond(c: &Call, mid: &str) -> Result<V> {
    let accept = c.body()?["accept"]
        .as_bool()
        .ok_or_else(|| Fault::bad("请确认是否加入工作区"))?;
    let mut tx = c.st.db.begin().await?;
    let query = if accept {
        "UPDATE workspace_members SET accepted=EXTRACT(EPOCH FROM clock_timestamp())"
    } else {
        "DELETE FROM workspace_members"
    };
    // 仅邮箱所有者可接受自己的待处理邀请，邀请编号本身不授予任何权限。
    let team: String = sqlx::query_scalar(&format!(
        "{query} WHERE id=$1 AND accepted IS NULL AND created+604800>EXTRACT(EPOCH FROM clock_timestamp()) AND email=
        (SELECT login FROM accounts WHERE id=$2) RETURNING team"
    ))
    .bind(mid)
    .bind(&c.user.principal)
    .fetch_one(&mut *tx)
    .await?;
    let actor = User {
        team: team.clone(),
        ..c.user.clone()
    };
    audit_tx(
        &mut tx,
        &actor,
        if accept {
            "member.join"
        } else {
            "member.decline"
        },
        mid,
        "",
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"team":team,"accepted":accept}))
}
