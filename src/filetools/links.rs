use super::*;
use crate::{
    auth,
    store::{api_port, port, url},
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, net::IpAddr};

pub struct Grant {
    pub id: String,
    pub sid: String,
    pub max_bytes: u64,
}

pub async fn manage(c: &Call, tail: &[&str]) -> Result<Response> {
    let s = c.st.get(&c.user.team, &c.sid).await?;
    c.user.check_env(&s.cfg)?;
    let original = auth::token(&c.st, &c.user, &c.sid, "envd");
    let issuer = original.split_once('.').ok_or_else(Fault::login)?.0;
    match (c.method.as_str(), tail) {
        ("GET", []) => {
            let rows:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'path',path,'method',method,
                'maxBytes',max_bytes,'expiresAt',expires) FROM file_links
                WHERE team=$1 AND sid=$2 AND (issuer=$3 OR $4) AND expires>$5 AND NOT revoked ORDER BY expires DESC")
                .bind(&s.team).bind(&s.id).bind(issuer).bind(c.user.owner()).bind(now()).fetch_all(&c.st.db).await?;
            Ok(ok(json!(rows)))
        }
        ("DELETE", [id]) => {
            sqlx::query_scalar::<_, String>(
                "UPDATE file_links SET revoked=true WHERE team=$1 AND sid=$2 AND id=$3
                AND (issuer=$4 OR $5) RETURNING id",
            )
            .bind(&s.team)
            .bind(&s.id)
            .bind(id)
            .bind(issuer)
            .bind(c.user.owner())
            .fetch_one(&c.st.db)
            .await?;
            c.st.audit(&c.user, "file.revoke", id, "撤销单文件短链", &c.rid)
                .await?;
            Ok(empty())
        }
        ("POST", []) => {
            if s.state != "running" || s.cfg.trial {
                return Err(Fault::conflict("仅运行中的实例可签发文件链接"));
            }
            let body = c.body()?;
            let max_bytes = int(&body["maxBytes"], MIB as i64, 1, MIB as i64)?;
            let method = body["method"]
                .as_str()
                .filter(|s| matches!(*s, "GET" | "POST"))
                .ok_or_else(|| Fault::bad("下载用 GET，上传用 POST"))?;
            let path = body["path"].as_str().unwrap_or_default();
            let info = file_info(c, path, method == "POST").await?;
            if method == "GET" && info["size"].as_u64().is_none_or(|n| n > max_bytes as u64) {
                return Err(size_error());
            }
            let ts = now() as i64;
            let mut expires = ts + int(&body["expiresIn"], 300, 1, 900)?;
            let mut username = String::new();
            let mut signature = format!("opensandbox_{}", random(32));
            // 官方 SDK 在客户端签名。统一网关 URL 本身没有实例或发起人，只登记通过本次身份复验的限时签名。
            if let Some(raw) = body.get("sdkUrl") {
                let sdk = url::Url::parse(raw.as_str().unwrap_or(""))
                    .map_err(|_| Fault::bad("SDK 文件链接无效"))?;
                let values: HashMap<_, _> = sdk.query_pairs().into_owned().collect();
                if sdk.path() != "/files"
                    || values.get("path").map(String::as_str) != Some(path)
                    || values.len() != sdk.query_pairs().count()
                    || !allowed_fields(&values)
                {
                    return Err(Fault::bad("SDK 文件链接参数不匹配"));
                }
                username = values.get("username").cloned().unwrap_or_default();
                if !matches!(username.as_str(), "" | "user") {
                    return Err(Fault::denied());
                }
                expires = values
                    .get("signature_expiration")
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v > ts && *v <= ts + 900)
                    .ok_or_else(|| Fault::bad("需使用 1 到 900 秒的 SDK 签名时效"))?;
                let op = if method == "GET" { "read" } else { "write" };
                let sum = Sha256::digest(format!("{path}:{op}:{username}:{original}:{expires}"));
                signature = format!("v1_{}", B64.encode(sum).trim_end_matches('='));
                if !values
                    .get("signature")
                    .is_some_and(|v| equal(v, &signature))
                {
                    return Err(Fault::denied());
                }
            }
            let id = id("link");
            let mut tx = c.st.db.begin().await?;
            quota::account_lock(&mut tx, &c.user.account, true).await?;
            crate::governance::lock_running(&mut tx, c).await?;
            let active: i64 =
                sqlx::query_scalar("SELECT count(*) FROM file_links WHERE team=$1 AND expires>$2")
                    .bind(&s.team)
                    .bind(now())
                    .fetch_one(&mut *tx)
                    .await?;
            if active >= 128 {
                return Err(Fault::quota("文件链接（含未过期的撤销记录）"));
            }
            sqlx::query("INSERT INTO file_links(id,team,sid,issuer,proof,signature_hash,path,method,username,max_bytes,expires)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
                .bind(&id).bind(&s.team).bind(&s.id).bind(issuer).bind(digest(&original)).bind(digest(&signature))
                .bind(path).bind(method).bind(&username).bind(max_bytes as i32).bind(expires as f64).execute(&mut *tx).await?;
            crate::store::audit_tx(
                &mut tx,
                &c.user,
                "file.issue",
                &id,
                "签发单文件短链",
                &c.rid,
            )
            .await?;
            tx.commit().await?;
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query
                .append_pair("path", path)
                .append_pair("signature", &signature)
                .append_pair("signature_expiration", &expires.to_string());
            if !username.is_empty() {
                query.append_pair("username", &username);
            }
            // 外部地址只来自已校验的 TLS 绑定，不信任客户端的 Host 或 SDK URL 主机。
            let public = port("OPENSANDBOX_TLS_PUBLIC_PORT", port("OPENSANDBOX_TLS_PORT", 18443));
            let origin = match &c.api_host {
                Some(host) if public == 443 => format!("https://{host}"),
                Some(host) => format!("https://{host}:{public}"),
                None => url(api_port()),
            };
            let relative = format!("/files?{}", query.finish());
            Ok(created(
                json!({"id":id,"sandboxID":s.id,"path":path,"method":method,"expiresAt":expires,"maxBytes":max_bytes,
                "url":format!("{origin}{relative}"),"relativeUrl":relative}),
            ))
        }
        _ => Err(Fault::absent()),
    }
}

fn allowed_fields(query: &HashMap<String, String>) -> bool {
    query.keys().all(|k| {
        matches!(
            k.as_str(),
            "path" | "signature" | "signature_expiration" | "username"
        )
    })
}

// 统一网关的 SDK URL 不带实例和签发人。持有 envd 凭据时可直接访问，
// 已登记的签名仍走原短链流程，保留撤销记录、大小上限和排队后二次鉴权。
pub async fn direct_sdk(
    st: &Store,
    method: &str,
    query: &HashMap<String, String>,
    headers: &axum::http::HeaderMap,
    ip: IpAddr,
) -> Result<Option<User>> {
    let get = |key: &str| query.get(key).map_or("", String::as_str);
    let signature = get("signature");
    let token = header(headers, "x-access-token");
    if token.is_empty() || !signature.starts_with("v1_") {
        return Ok(None);
    }
    let user = auth::authenticate(st, headers, ip, "/files").await?;
    let op = match method {
        "GET" => "read",
        "POST" => "write",
        _ => return Err(Fault::absent()),
    };
    let path = get("path");
    let username = get("username");
    let expires = get("signature_expiration");
    let ts = now() as i64;
    if !allowed_fields(query)
        || path.is_empty()
        || !matches!(username, "" | "user")
        || !expires
            .parse::<i64>()
            .is_ok_and(|v| v > ts && v <= ts + 900)
    {
        return Err(Fault::absent());
    }
    let sum = Sha256::digest(format!("{path}:{op}:{username}:{token}:{expires}"));
    if !equal(
        signature,
        &format!("v1_{}", B64.encode(sum).trim_end_matches('=')),
    ) {
        return Err(Fault::absent());
    }
    let registered: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM file_links WHERE signature_hash=$1)")
            .bind(digest(signature))
            .fetch_one(&st.db)
            .await?;
    Ok((!registered).then_some(user))
}

pub async fn resolve(
    st: &Store,
    method: &str,
    query: &HashMap<String, String>,
    ip: IpAddr,
) -> Result<(User, Grant)> {
    if !allowed_fields(query) {
        return Err(Fault::absent());
    }
    let get = |key: &str| query.get(key).map_or("", String::as_str);
    let (id,sid,team,issuer,proof,limit):(String,String,String,String,String,i32)=
        sqlx::query_as("SELECT id,sid,team,issuer,proof,max_bytes FROM file_links
            WHERE signature_hash=$1 AND path=$2 AND method=$3 AND username=$4 AND expires::bigint::text=$5
            AND expires>$6 AND NOT revoked")
        .bind(digest(get("signature"))).bind(get("path")).bind(method).bind(get("username"))
        .bind(get("signature_expiration")).bind(now()).fetch_one(&st.db).await?;
    let u = auth::issuer_user(st, &team, &issuer, ip)
        .await
        .map_err(|_| Fault::absent())?;
    if !equal(&proof, &digest(auth::token(st, &u, &sid, "envd"))) {
        return Err(Fault::absent());
    }
    Ok((
        u,
        Grant {
            id,
            sid,
            max_bytes: limit as u64,
        },
    ))
}

pub async fn check_link(st: &Store, s: &Session, id: &str) -> Result<()> {
    // 排队后再次核对期限和撤销状态，持链接的外部访问无权唤醒暂停实例。
    if s.state != "running" {
        return Err(Fault::conflict("实例未运行，文件链接不可用"));
    }
    sqlx::query("SELECT 1 FROM file_links WHERE id=$1 AND team=$2 AND sid=$3 AND expires>$4 AND NOT revoked")
        .bind(id).bind(&s.team).bind(&s.id).bind(now()).fetch_one(&st.db).await?;
    Ok(())
}
