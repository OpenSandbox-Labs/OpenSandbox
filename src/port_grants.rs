//! 端口委托只允许 HTTP 读请求。分享页只取得固定端口的响应，不下发 envd 或通用流量凭据。
use crate::{
    auth,
    gateway::*,
    model::*,
    quota,
    store::{Store, audit_tx},
};
use axum::response::Response;
use serde_json::{Value as V, json};
use std::net::IpAddr;

pub const PREFIX: &str = "rp_";

fn open(s: &Session, port: u16) -> bool {
    s.state == "running"
        && !s.light_sleep
        && !s.cfg.trial
        && s.cfg.warm.is_none()
        && s.deadline > now()
        && crate::service::allowed(&s.cfg.network, port)
}

pub async fn manage(c: &Call, port: &str, extra: &[&str]) -> Result<Response> {
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|v| *v != 0)
        .ok_or_else(|| Fault::bad("请指定有效端口"))?;
    let u = &c.user;
    let sid = &c.sid;
    let owner = u.subject();
    if u.key_scope.is_some() || u.access == "viewer" {
        return Err(Fault::denied());
    }
    let mut tx = c.st.db.begin().await?;
    if c.method == "POST" {
        quota::account_lock(&mut tx, &u.account, true).await?;
    }
    match (c.method.as_str(), extra) {
        ("GET", []) => {
            let entries:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'port',port,'expiresAt',expires)
              FROM port_grants WHERE team=$1 AND sid=$2 AND port=$3 AND expires>$4 AND (principal=$5 OR $6)
              ORDER BY expires DESC")
                .bind(&u.team).bind(sid).bind(i32::from(port)).bind(now()).bind(owner).bind(u.owner()).fetch_all(&mut *tx).await?;
            tx.commit().await?;
            Ok(ok(json!(entries)))
        }
        ("DELETE", [grant]) => {
            sqlx::query_scalar::<_, String>(
                "DELETE FROM port_grants WHERE team=$1 AND sid=$2 AND port=$3 AND id=$4
              AND (principal=$5 OR $6) RETURNING id",
            )
            .bind(&u.team)
            .bind(sid)
            .bind(i32::from(port))
            .bind(grant)
            .bind(owner)
            .bind(u.owner())
            .fetch_one(&mut *tx)
            .await?;
            audit_tx(&mut tx, u, "port.revoke", grant, "撤销端口分享", &c.rid).await?;
            tx.commit().await?;
            Ok(empty())
        }
        ("POST", []) => {
            let body = c.body()?;
            if body.as_object().unwrap().keys().any(|k| k != "expiresIn") {
                return Err(Fault::bad("仅支持指定 expiresIn 有效秒数"));
            }
            let ttl = int(&body["expiresIn"], 300, 1, 900)?;
            let doc: V =
                sqlx::query_scalar("SELECT doc FROM sessions WHERE team=$1 AND id=$2 FOR SHARE")
                    .bind(&u.team)
                    .bind(sid)
                    .fetch_one(&mut *tx)
                    .await?;
            let s: Session = serde_json::from_value(doc)?;
            if !open(&s, port) {
                return Err(Fault::conflict("请先运行实例并在设置中开放该端口"));
            }
            let active: i64 =
                sqlx::query_scalar("SELECT count(*) FROM port_grants WHERE team=$1 AND expires>$2")
                    .bind(&u.team)
                    .bind(now())
                    .fetch_one(&mut *tx)
                    .await?;
            if active >= 128 {
                return Err(Fault::quota("未过期的端口分享"));
            }
            let expires = (now() + ttl as f64).min(s.deadline);
            let grant = id("share");
            let raw = format!("{PREFIX}{}", random(32));
            let token = auth::token(&c.st, u, sid, "traffic");
            let issuer = token.split_once('.').ok_or_else(Fault::login)?.0;
            sqlx::query("INSERT INTO port_grants(id,team,sid,port,principal,issuer,proof,signature_hash,expires,generation)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(&grant).bind(&u.team).bind(sid).bind(i32::from(port)).bind(owner).bind(issuer)
                .bind(digest(&token)).bind(digest(&raw)).bind(expires).bind(s.generation as i64).execute(&mut *tx).await?;
            audit_tx(
                &mut tx,
                u,
                "port.issue",
                &grant,
                &format!("只读分享 {sid} 的 {port} 端口"),
                &c.rid,
            )
            .await?;
            tx.commit().await?;
            Ok(created(
                json!({"id":grant,"port":port,"expiresAt":expires,"token":raw,"methods":["GET","HEAD"]}),
            ))
        }
        _ => Err(Fault::absent()),
    }
}

pub struct Visit {
    pub user: User,
    pub sid: String,
    pub port: u16,
    pub id: String,
}

// 长连接每次重验同一签发者，轮换 Key、注销或撤回成员授权均不可由仍有效的分享时间覆盖。
pub async fn resolve(st: &Store, raw: &str, ip: IpAddr) -> Result<Visit> {
    if !raw.starts_with(PREFIX) || raw.len() != PREFIX.len() + 64 {
        return Err(Fault::absent());
    }
    let (id, team, sid, port, issuer, proof): (String, String, String, i32, String, String) =
        sqlx::query_as(
            "SELECT g.id,g.team,g.sid,g.port,g.issuer,g.proof FROM port_grants g
        JOIN sessions s ON s.team=g.team AND s.id=g.sid
        WHERE g.signature_hash=$1 AND g.expires>$2 AND s.state IN ('running','resizing')
          AND (s.doc->>'deadline')::float8>$2 AND (s.doc->>'generation')::bigint=g.generation",
        )
        .bind(digest(raw))
        .bind(now())
        .fetch_one(&st.db)
        .await?;
    let user = auth::issuer_user(st, &team, &issuer, ip).await?;
    if user.key_scope.is_some() {
        return Err(Fault::absent());
    }
    if !equal(&proof, &digest(auth::token(st, &user, &sid, "traffic"))) {
        return Err(Fault::absent());
    }
    Ok(Visit {
        user,
        sid,
        port: port as u16,
        id,
    })
}

pub async fn preview(c: &Call) -> Result<Response> {
    let raw = auth::header(&c.headers, "x-opensandbox-share");
    let (grant, port) = c.share.as_ref().ok_or_else(Fault::absent)?;
    let path = if c.q("path").is_empty() {
        "/"
    } else {
        c.q("path")
    };
    let body = json!({"op":"preview","port":port,"path":path,"seconds":5,"_share":grant});
    let response = c.job(&c.sid, "observe", body).route(&c.st).await?;
    // 客体响应可能较慢。交付前再检查撤权，始终以 JSON 返回，不在控制台域执行客户脚本。
    resolve(&c.st, raw, c.ip).await?;
    Ok(ok(response))
}

pub async fn check(st: &Store, s: &Session, args: &V) -> Result<()> {
    let id = args["_share"].as_str().ok_or_else(Fault::absent)?;
    let port = int(&args["port"], 0, 1, 65535)? as u16;
    if !open(s, port) {
        return Err(Fault::absent());
    }
    sqlx::query("SELECT 1 FROM port_grants WHERE team=$1 AND sid=$2 AND id=$3 AND port=$4 AND expires>$5 AND generation=$6")
        .bind(&s.team).bind(&s.id).bind(id).bind(i32::from(port)).bind(now()).bind(s.generation as i64).fetch_one(&st.db).await?;
    Ok(())
}
