use crate::key_scope::Action::{Execute, Files, Preview};
use crate::{model::*, store::*};
use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use redis::AsyncCommands;
use serde_json::{Value as V, json};
use std::net::IpAddr;

pub fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}
// 交互令牌绑定浏览器会话和成员授权版本，长期密钥的令牌绑定被签发时的密钥摘要。
pub(crate) fn token(st: &Store, u: &User, sid: &str, kind: &str) -> String {
    let issuer = if !u.session_id.is_empty() {
        &u.session_id
    } else if u.api_digest.is_some() {
        &u.actor
    } else {
        "session"
    };
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(st.signer.as_bytes()).unwrap();
    mac.update(
        format!(
            "{}:{}:{}:{sid}:{kind}:{issuer}:{}:{}",
            st.ns,
            u.team,
            u.epoch,
            u.api_digest.as_deref().unwrap_or(""),
            format_args!("{}:{}", u.grant, u.use_secrets)
        )
        .as_bytes(),
    );
    format!("{issuer}.{}", hex::encode(mac.finalize().into_bytes()))
}
pub async fn with_tokens(st: &Store, u: &User, mut info: V) -> Result<V> {
    if let Some(sid) = info["sandboxID"].as_str().map(String::from) {
        u.check_target(&sid, info["templateID"].as_str().unwrap_or_default())?;
        if u.allows(Execute) || u.allows(Files) {
            info["envdAccessToken"] = json!(token(st, u, &sid, "envd"));
        }
        // SDK 的上下文接口使用 traffic；预览入口仍独立核验预览权限和端口。
        if u.allows(Execute) || u.allows(Preview) {
            info["trafficAccessToken"] = json!(token(st, u, &sid, "traffic"));
        }
        let bound:Option<String>=sqlx::query_scalar("SELECT substr(name,3) FROM objects WHERE kind='domain' AND team=$1 AND name LIKE '*.%' AND data->>'status'='ready' ORDER BY updated DESC,id LIMIT 1")
           .bind(&u.team).fetch_optional(&st.db).await?;
        let tls = port("OPENSANDBOX_TLS_PUBLIC_PORT", port("OPENSANDBOX_TLS_PORT", 18443));
        info["domain"] = json!(match bound {
            Some(host) if tls == 443 => host,
            Some(host) if tls > 0 => format!("{host}:{tls}"),
            _ => format!("127.0.0.1:{}", api_port()),
        });
    }
    Ok(info)
}
pub(crate) async fn user(st: &Store, team: &str, actor: &str, role: &str) -> Result<User> {
    let (account, epoch, enabled): (String, i32, bool) = sqlx::query_as(
        "SELECT a.id,a.epoch,a.enabled AND t.enabled
        FROM teams t JOIN accounts a ON a.id=t.account WHERE t.id=$1",
    )
    .bind(team)
    .fetch_optional(&st.db)
    .await?
    .ok_or_else(Fault::login)?;
    if !enabled {
        return Err(Fault::denied());
    }
    Ok(User {
        api_digest: None,
        account,
        epoch,
        team: team.into(),
        actor: actor.into(),
        role: role.into(),
        region: crate::placement::region(),
        ..Default::default()
    })
}
pub(crate) async fn issue(st: &Store, u: &User, ticket: bool) -> Result<V> {
    let key = if ticket { "ticket" } else { "session" };
    let value = random(32);
    let mut rc = st.redis.clone();
    let ttl = if ticket { 60 } else { 3600 };
    rc.set_ex::<_, _, ()>(
        st.key(&format!("{key}:{}", digest(&value))),
        serde_json::to_string(u)?,
        ttl,
    )
    .await?;
    Ok(json!({(key):value,"role":u.role,"expiresIn":ttl}))
}
pub async fn login(
    st: &Store,
    h: &HeaderMap,
    op: &str,
    body: &V,
    ip: IpAddr,
    rid: &str,
) -> Result<V> {
    let mut rc = st.redis.clone();
    match op {
        "admin" => {
            if !equal(&secret("admin.key")?, header(h, "x-admin-key")) {
                return Err(Fault::login());
            }
            let role = body["role"].as_str().unwrap_or("admin");
            if !matches!(role, "admin" | "viewer" | "ops" | "reviewer") {
                return Err(Fault::denied());
            }
            // 签发人可绑定值班工号。未指定时分配独立的临时席位，不能把同角色的两次处置记作同一个人。
            let operator = match body.get("operator") {
                Some(v) => v
                    .as_str()
                    .filter(|v| safe_id(v))
                    .ok_or_else(|| Fault::bad("值班标识仅允许字母、数字、下划线和短横线"))?
                    .to_owned(),
                None => random(6),
            };
            issue(
                st,
                &User {
                    actor: format!("operator/{role}/{operator}"),
                    role: role.into(),
                    ..Default::default()
                },
                true,
            )
            .await
        }
        "ticket" => {
            let bootstrap = header(h, "x-api-key");
            for team in ["demo", "other"] {
                if equal(&secret(&format!("{team}.key"))?, bootstrap) {
                    return issue(st, &user(st, team, team, "tenant").await?, true).await;
                }
            }
            Err(Fault::login())
        }
        "redeem" if !header(h, "x-admin-key").is_empty() => {
            // 只接受向导签发的随机令牌，部署根密钥仍仅用于服务节点签发短期票据。
            let actor: String = sqlx::query_scalar("SELECT data->>'actor' FROM settings WHERE name='initial_admin' AND data->>'digest'=$1")
                .bind(digest(header(h,"x-admin-key"))).fetch_optional(&st.db).await?.ok_or_else(Fault::login)?;
            let u = User {
                actor,
                role: "admin".into(),
                ..Default::default()
            };
            st.audit(&u, "login", "", "管理员令牌", rid).await?;
            issue(st, &u, false).await
        }
        "redeem" => {
            // GETDEL 确保跨副本单次兑换。浏览器不会拿到签发票据所用的长期凭据。
            let key = st.key(&format!("ticket:{}", digest(header(h, "x-opensandbox-ticket"))));
            let raw: Option<String> = redis::cmd("GETDEL").arg(key).query_async(&mut rc).await?;
            let u: User = serde_json::from_str(&raw.ok_or_else(Fault::login)?)?;
            st.audit(&u, "login", &u.account, "短期票据", rid).await?;
            issue(st, &u, false).await
        }
        "logout" => {
            rc.del::<_, ()>(st.key(&format!("session:{}", digest(header(h, "x-opensandbox-session")))))
                .await?;
            Ok(json!({}))
        }
        "send_code" => crate::mailer::request(st, body, ip).await,
        "verify_code" => crate::mailer::verify(st, body, rid).await,
        _ => Err(Fault::absent()),
    }
}
pub async fn authenticate(st: &Store, h: &HeaderMap, ip: IpAddr, path: &str) -> Result<User> {
    let admin = path.starts_with("/admin/api/");
    let console = path.starts_with("/console/");
    let session = header(h, "x-opensandbox-session");
    let sid = header(h, "e2b-sandbox-id");
    let guest = matches!(path, "/health" | "/execute" | "/files" | "/contexts")
        || path.starts_with("/process.Process/")
        || path.starts_with("/filesystem.Filesystem/")
        || path.starts_with("/contexts/");
    if guest {
        let team: String =
            sqlx::query_scalar("SELECT team FROM sessions WHERE id=$1 AND state<>'deleted'")
                .bind(sid)
                .fetch_one(&st.db)
                .await?;
        let envd = header(h, "x-access-token");
        let traffic = header(h, "e2b-traffic-access-token");
        // 官方 SDK 在 contexts 路由仅发送 traffic。真正执行代码必须提供 envd 令牌。
        if !traffic.is_empty() && path.starts_with("/contexts") && !path.ends_with("/cancel") {
            return verify(st, &team, sid, traffic, "traffic", ip).await;
        }
        return verify(st, &team, sid, envd, "envd", ip).await;
    }
    if !session.is_empty() || admin || console {
        let raw: Option<String> = st
            .redis
            .clone()
            .get(st.key(&format!("session:{}", digest(session))))
            .await?;
        let u: User = serde_json::from_str(&raw.ok_or_else(Fault::login)?)?;
        // 管理员凭证不能进入租户数据面，租户也不能通过指定 Team ID 越权。
        if u.admin() != admin {
            return Err(Fault::denied());
        }
        if admin {
            return Ok(u);
        }
        return crate::workspace::scope_session(
            st,
            u,
            header(h, "x-opensandbox-team"),
            &format!("s-{}", digest(session)),
        )
        .await;
    }
    let api_key = if path == "/mcp" && h.contains_key("authorization") {
        header(h, "authorization")
            .strip_prefix("Bearer ")
            .unwrap_or_default()
    } else {
        header(h, "x-api-key")
    };
    if api_key.is_empty() {
        return Err(Fault::login());
    }
    for bootstrap in ["demo", "other"] {
        if equal(api_key, &secret(&format!("{bootstrap}.key"))?) {
            return user(st, bootstrap, "session", "api").await;
        }
    }
    let (team, key): (String, V) =
        sqlx::query_as("SELECT team,data FROM objects WHERE kind='key' AND data->>'_digest'=$1")
            .bind(digest(api_key))
            .fetch_optional(&st.db)
            .await?
            .ok_or_else(Fault::login)?;
    access(&key, ip)?;
    let mut u = user(
        st,
        &team,
        key["id"].as_str().ok_or_else(Fault::login)?,
        "api",
    )
    .await?;
    // 受限工具密钥不能从普通控制面签发数据令牌，或绕过工具白名单。
    if let Some(tools) = key.get("mcpTools") {
        if path != "/mcp" {
            return Err(Fault::denied());
        }
        u.mcp_tools = Some(serde_json::from_value(tools.clone())?);
    }
    apply_key(&mut u, &key)?;
    if u.key_scope.is_some() && path == "/mcp" {
        return Err(Fault::denied());
    }
    Ok(u)
}
// 主密钥、派生令牌和工具代签共用同一版本，权限不随调用端变成默认全量。
pub(crate) fn apply_key(u: &mut User, key: &V) -> Result<()> {
    u.api_digest = Some(key["_digest"].as_str().ok_or_else(Fault::login)?.to_owned());
    u.use_secrets = key["allowSecrets"] == true;
    u.grant = key["_grant"].as_str().unwrap_or_default().to_owned();
    u.key_scope = key
        .get("policy")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?;
    Ok(())
}
pub async fn verify(
    st: &Store,
    team: &str,
    sid: &str,
    raw: &str,
    kind: &str,
    ip: IpAddr,
) -> Result<User> {
    let (issuer, _) = raw.split_once('.').ok_or_else(Fault::absent)?;
    let u = issuer_user(st, team, issuer, ip).await?;
    if !equal(raw, &token(st, &u, sid, kind)) {
        return Err(Fault::absent());
    }
    Ok(u)
}

// 文件链接和原生令牌复用实时发起人检查，不能把签发时的成员权限当作永久权限。
pub(crate) async fn issuer_user(st: &Store, team: &str, issuer: &str, ip: IpAddr) -> Result<User> {
    if let Some(d) = issuer.strip_prefix("s-") {
        let record: Option<String> = st
            .redis
            .clone()
            .get(st.key(&format!("session:{d}")))
            .await?;
        let original: User = serde_json::from_str(&record.ok_or_else(Fault::absent)?)?;
        let mut u = crate::workspace::scope_session(st, original, team, issuer)
            .await
            .map_err(|_| Fault::absent())?;
        if u.access == "viewer" {
            return Err(Fault::absent());
        }
        u.role = "guest".into();
        return Ok(u);
    }
    let mut u = user(st, team, issuer, "guest").await?;
    if issuer != "session" {
        let key: V =
            sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='key'")
                .bind(team)
                .bind(issuer)
                .fetch_one(&st.db)
                .await?;
        if key.get("mcpTools").is_some() {
            return Err(Fault::absent());
        }
        access(&key, ip).map_err(|_| Fault::absent())?;
        apply_key(&mut u, &key).map_err(|_| Fault::absent())?;
    }
    Ok(u)
}
fn access(key: &V, ip: IpAddr) -> Result<()> {
    if key["enabled"] != true || key["expiresAt"].as_f64().is_some_and(|t| t <= now()) {
        return Err(Fault::login());
    }
    let hits = key["cidrs"].as_array().is_some_and(|list| {
        list.iter().any(|c| {
            c.as_str()
                .and_then(|s| s.parse::<ipnet::IpNet>().ok())
                .is_some_and(|net| net.contains(&ip))
        })
    });
    if (key["mode"] == "allow" && !hits) || (key["mode"] == "deny" && hits) {
        return Err(Fault::denied());
    }
    if let Some(vpc) = key["vpc"].as_str().filter(|s| !s.is_empty()) {
        let mapped = env_or("OPENSANDBOX_VPC_CIDRS", "")
            .split(',')
            .filter_map(|s| s.split_once('='))
            .any(|(id, cidr)| {
                id == vpc
                    && cidr
                        .parse::<ipnet::IpNet>()
                        .is_ok_and(|net| net.contains(&ip))
            });
        if !mapped {
            return Err(Fault::denied());
        }
    }
    Ok(())
}
