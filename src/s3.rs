//! 对象存储授权只允许在一个工作区前缀和一台指定实例之间交付文件，不能作为网络代理。
pub(crate) mod client;

use crate::{
    auth, filetools,
    gateway::Call,
    model::*,
    quota,
    store::{Store, Tx, audit_tx, run_root},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Access {
    Read,
    Write,
    ReadWrite,
}
impl Access {
    fn allows(self, requested: Access) -> bool {
        self == Self::ReadWrite || self == requested
    }
}
fn denied() -> Fault {
    Fault::new(403, "s3_policy", "对象授权不可用或超出可访问范围")
}
fn exhausted() -> Fault {
    Fault::new(429, "s3_budget", "超出本次授权的累计传输额度")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Grant {
    sid: String,
    key: Option<String>,
    bucket: String,
    prefix: String,
    access: Access,
    seconds: u32,
    budget_bytes: u64,
}

pub async fn release(tx: &mut Tx<'_>, sid: &str) -> Result<()> {
    sqlx::query("DELETE FROM objects WHERE kind='s3' AND data->>'sid'=$1")
        .bind(sid)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// 对象交接同时跨越文件和网络边界，限定密钥无法用单项权限代为读写沙箱文件。
fn check_access(user: &User) -> Result<()> {
    use crate::key_scope::Action::{Egress, Files};
    if user.allows(Egress) && user.allows(Files) {
        Ok(())
    } else {
        Err(denied())
    }
}

// 用户委托跟随本人工作区身份；Agent 仅可使用所有者明确指定的命名 Key。
// 密钥重置、收窄后恢复、成员降级后恢复、账号撤权都会改变绑定。
fn binding(u: &User) -> String {
    digest(
        json!([
            u.team,
            u.epoch,
            u.role,
            u.principal,
            u.principal_epoch,
            u.actor,
            u.grant,
            u.api_digest,
            u.access
        ])
        .to_string(),
    )
}
async fn recipient(c: &Call, key: Option<&str>, sid: &str) -> Result<User> {
    let u = &c.user;
    let s = c.st.get(&u.team, sid).await?;
    u.check_env(&s.cfg)?;
    if s.cfg.trial || !matches!(s.state.as_str(), "running" | "paused") {
        return Err(Fault::conflict("请选择运行中或已暂停的沙箱"));
    }
    let Some(key) = key else { return Ok(u.clone()) };
    if !u.owner() {
        return Err(Fault::denied());
    }
    let k: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE kind='key' AND team=$1 AND id=$2
        AND data->'enabled'='true' AND coalesce((data->>'expiresAt')::float8,$3+1::float8)>$3",
    )
    .bind(&u.team)
    .bind(key)
    .bind(now())
    .fetch_one(&c.st.db)
    .await?;
    let mut agent = auth::user(&c.st, &u.team, key, "api").await?;
    auth::apply_key(&mut agent, &k)?;
    agent.check_instance(&s)?;
    Ok(agent)
}

async fn issue(c: &Call, source: &client::Source) -> Result<V> {
    let g: Grant = serde_json::from_slice(&c.raw)?;
    if !(1..=86400).contains(&g.seconds) || !(1..=64 * MIB).contains(&g.budget_bytes) {
        return Err(Fault::bad(
            "有效期 1 至 86400 秒，累计传输额度 1 字节至 64 MiB",
        ));
    }
    if !source.allows(&g.bucket, &g.prefix, g.access) {
        return Err(denied());
    }
    // 所有者和被指定的密钥都必须有权操作该实例的原环境。
    let who = recipient(c, g.key.as_deref(), &g.sid).await?;
    check_access(&who)?;
    let mut tx = c.st.db.begin().await?;
    quota::account_lock(&mut tx, &c.user.account, true).await?;
    sqlx::query("SELECT id FROM sessions WHERE team=$1 AND id=$2 AND state IN ('running','paused') FOR SHARE")
        .bind(&c.user.team).bind(&g.sid).fetch_one(&mut *tx).await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM egress_blocks WHERE sid=$1)")
        .bind(&g.sid)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(denied());
    }
    let active:i64=sqlx::query_scalar("SELECT count(*) FROM objects WHERE team=$1 AND kind='s3' AND (data->>'expiresAt')::float8>$2")
        .bind(&c.user.team).bind(now()).fetch_one(&mut *tx).await?;
    if active >= 64 {
        return Err(Fault::new(
            429,
            "s3_limit",
            "单个工作区最多同时保留 64 项有效对象授权",
        ));
    }
    let uid = id("s3");
    let data = json!({"sid":g.sid,"bucket":g.bucket,"prefix":g.prefix,"access":g.access,
        "key":g.key,"_binding":binding(&who),"_source":source.identity(),
        "expiresAt":now()+g.seconds as f64,"budgetBytes":g.budget_bytes,"usedBytes":0});
    let row = Store::add(&mut tx, &c.user, "s3", &uid, &uid, data).await?;
    audit_tx(&mut tx, &c.user, "s3.grant", &uid, &g.sid, &c.rid).await?;
    tx.commit().await?;
    Ok(public(row))
}

pub async fn manage(c: &Call, p: &[&str]) -> Result<V> {
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    match (c.method.as_str(), p) {
        ("GET", []) => {
            let source = client::source(&c.user.team)?;
            let identity = source.as_ref().map(client::Source::identity);
            let stamp = binding(&c.user);
            let items = c.st.items(&c.user.team, "s3").await?;
            let grants: Vec<_> = items
                .into_iter()
                .filter(|g| g["expiresAt"].as_f64().is_some_and(|t| t > now()))
                .map(|mut g| {
                    g["mine"] = json!(
                        g["_binding"] == stamp
                            && identity.as_deref().is_some_and(|src| g["_source"] == src)
                    );
                    public(g)
                })
                .collect();
            Ok(json!({"source":source.as_ref().map(client::Source::view),"grants":grants}))
        }
        ("POST", []) => issue(c, &client::source(&c.user.team)?.ok_or_else(denied)?).await,
        ("DELETE", [id]) => {
            let mut tx = c.st.db.begin().await?;
            sqlx::query("DELETE FROM objects WHERE team=$1 AND id=$2 AND kind='s3' RETURNING id")
                .bind(&c.user.team)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
            audit_tx(&mut tx, &c.user, "s3.revoke", id, "", &c.rid).await?;
            tx.commit().await?;
            Ok(json!({"id":id}))
        }
        _ => Err(Fault::absent()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    limit: Option<u32>,
    cursor: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    path: String,
    key: String,
    etag: Option<String>,
}

struct Request<'a> {
    c: &'a Call,
    id: &'a str,
    generation: u64,
    root: client::Source,
    binding: String,
}

impl Request<'_> {
    // 网络读和客体读都可能排队。提交前再次核对密钥、私享权限、节点策略和执行代次。
    async fn current(&self) -> Result<V> {
        let c = self.c;
        let user = auth::authenticate(&c.st, &c.headers, c.ip, &c.path).await?;
        if self.binding != binding(&user) {
            return Err(denied());
        }
        let s = c.st.get(&user.team, &c.sid).await?;
        check_access(&user)?;
        user.check_instance(&s)?;
        if s.generation != self.generation || s.state != "running" || s.deadline <= now() {
            return Err(denied());
        }
        let obj = c.st.item(&user.team, "s3", self.id).await?;
        if obj["sid"] != s.id
            || obj["_binding"] != self.binding
            || obj["expiresAt"].as_f64().is_none_or(|t| t <= now())
            || obj["_source"] != self.root.identity()
            || client::source(&user.team)?.is_none_or(|r| obj["_source"] != r.identity())
        {
            return Err(denied());
        }
        Ok(obj)
    }
    async fn charge(&self, n: u64, action: &str) -> Result<()> {
        self.current().await?;
        let c = self.c;
        // 多个 API 副本原子预占累计字节。下游结果不确定时不退还已发起的传输，避免重试绕过额度。
        let mut tx = c.st.db.begin().await?;
        let result=sqlx::query("UPDATE objects SET data=jsonb_set(data,'{usedBytes}',to_jsonb((data->>'usedBytes')::bigint+$3::bigint)),updated=$4
            WHERE team=$1 AND id=$2 AND kind='s3' AND (data->>'expiresAt')::float8>extract(epoch FROM clock_timestamp())
            AND (data->>'usedBytes')::bigint+$3::bigint<=(data->>'budgetBytes')::bigint")
            .bind(&c.user.team).bind(self.id).bind(n as i64).bind(now()).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(exhausted());
        }
        audit_tx(
            &mut tx,
            &c.user,
            "s3.dispatch",
            self.id,
            &format!("{action} {} {n}", c.sid),
            &c.rid,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn execute(&self, op: &str) -> Result<V> {
        let c = self.c;
        let grant = self.current().await?;
        let prefix = grant["prefix"].as_str().ok_or_else(denied)?;
        let access: Access = serde_json::from_value(grant["access"].clone())?;
        let writing = op == "export";
        if !access.allows(if writing { Access::Write } else { Access::Read }) {
            return Err(denied());
        }
        if op == "list" {
            let args: Listing = serde_json::from_value(c.body()?)?;
            let limit = args.limit.unwrap_or(50);
            if !(1..=100).contains(&limit)
                || args
                    .cursor
                    .as_ref()
                    .is_some_and(|s| s.is_empty() || s.len() > 4096)
            {
                return Err(Fault::bad("分页参数无效"));
            }
            let page = self
                .root
                .list(&c.st, prefix, limit, args.cursor.as_deref())
                .await?;
            self.current().await?;
            return Ok(page);
        }
        let transfer: Transfer = serde_json::from_slice(&c.raw)?;
        if !client::valid_key(&transfer.key) || prefix.len() + transfer.key.len() > 1024 {
            return Err(Fault::bad("请填写授权目录内的相对对象名"));
        }
        if let Some(tag) = &transfer.etag
            && (writing
                || tag.len() > 128
                || !tag
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .is_some_and(|t| {
                        !t.is_empty() && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                    }))
        {
            return Err(Fault::bad("请使用列表返回的对象版本"));
        }
        let key = format!("{prefix}{}", transfer.key);
        let remaining = grant["budgetBytes"]
            .as_u64()
            .ok_or_else(denied)?
            .saturating_sub(grant["usedBytes"].as_u64().ok_or_else(denied)?);
        // 额度耗尽后不再读取沙箱或上游内容，并发请求仍需下面的事务预占。
        if remaining == 0 {
            return Err(exhausted());
        }
        let path = transfer.path;
        let file = filetools::file_info(c, &path, !writing).await?;
        let version = file["version"].as_str().ok_or_else(Fault::busy)?;
        let data = if writing {
            let n = file["size"].as_u64().ok_or_else(Fault::busy)?;
            if n > MIB {
                return Err(client::size_error());
            }
            if n > remaining {
                return Err(exhausted());
            }
            let reply = c
                .job(
                    &c.sid,
                    "observe",
                    json!({"op":"read","path":path,"version":version}),
                )
                .route(&c.st)
                .await?;
            B64.decode(reply["data"].as_str().ok_or_else(Fault::busy)?)
                .map_err(|_| Fault::busy())?
        } else {
            if !version.is_empty() {
                return Err(Fault::conflict("目标文件已存在，请换一个路径"));
            }
            self.root
                .read(&c.st, &key, transfer.etag.as_deref(), remaining)
                .await?
        };
        let size = data.len() as u64;
        if size > MIB {
            return Err(client::size_error());
        }
        let hash = digest(&data);
        self.charge(size.max(1), op).await?;
        if writing {
            self.root.put(&c.st, &key, data).await?;
        } else {
            // 只传递可复验的签发者标识，Worker 不持有登录票据、API Key 或对象存储凭据。
            let issuer = if c.user.owner() {
                &c.user.session_id
            } else {
                &c.user.actor
            };
            c.job(
                &c.sid,
                "s3_import",
                json!({"grant":self.id,"issuer":issuer,"peer":c.ip,"generation":self.generation,
              "path":path,"data":B64.encode(data)}),
            )
            .route(&c.st)
            .await?;
        }
        Ok(json!({"size":size,"sha256":hash,"key":transfer.key,"path":path,"requestId":c.rid}))
    }
}

// Worker 在实例锁内处理提交，暂停、恢复或撤权后丢弃旧请求，不自动拉起实例。
pub async fn claim(st: &Store, s: &Session, args: &V) -> Result<V> {
    if s.state != "running" || args["generation"] != s.generation {
        return Err(denied());
    }
    let stored = st
        .item(&s.team, "s3", args["grant"].as_str().ok_or_else(denied)?)
        .await?;
    let issuer = args["issuer"].as_str().ok_or_else(denied)?;
    let mut user = auth::issuer_user(
        st,
        &s.team,
        issuer,
        serde_json::from_value(args["peer"].clone())?,
    )
    .await?;
    // issuer_user 复验结果默认用于 Guest。这里匹配的授权签给控制台所有者或具名 API 密钥。
    user.role = if user.api_digest.is_some() {
        "api"
    } else {
        "tenant"
    }
    .into();
    check_access(&user)?;
    user.check_instance(s)?;
    if stored["sid"] != s.id
        || stored["_binding"] != binding(&user)
        || stored["expiresAt"].as_f64().is_none_or(|t| t <= now())
    {
        return Err(denied());
    }
    Ok(json!({"op":"write","path":args["path"],"data":args["data"],"version":""}))
}

pub async fn dispatch(c: &Call, p: &[&str]) -> Result<V> {
    if !(c.user.owner() || c.user.role == "api" && c.user.api_digest.is_some())
        || !c.query.is_empty()
    {
        return Err(denied());
    }
    let s = c.st.get(&c.user.team, &c.sid).await?;
    check_access(&c.user)?;
    c.user.check_instance(&s)?;
    if s.cfg.trial || s.cfg.warm.is_some() || s.state != "running" {
        return Err(Fault::conflict("请先恢复正式实例"));
    }
    let root = client::source(&s.team)?.ok_or_else(denied)?;
    let binding = binding(&c.user);
    match (c.method.as_str(), p) {
        ("GET", []) => {
            let grants: Vec<V> = sqlx::query_scalar(
                "SELECT data-'_binding'-'_source' FROM objects
                WHERE kind='s3' AND team=$1 AND data->>'sid'=$2 AND data->>'_binding'=$3
                AND data->>'_source'=$4 AND (data->>'expiresAt')::float8>$5 ORDER BY created DESC",
            )
            .bind(&s.team)
            .bind(&s.id)
            .bind(binding)
            .bind(root.identity())
            .bind(now())
            .fetch_all(&c.st.db)
            .await?;
            Ok(json!(grants))
        }
        ("POST", [id, action @ ("list" | "import" | "export")]) => {
            let request = Request {
                c,
                id,
                generation: s.generation,
                root,
                binding,
            };
            let result = request.execute(action).await;
            let reason = result.as_ref().err().map_or("ok", |e| &e.reason);
            // 只记经过身份检查的实例和固定结果，不记对象名、目录、客户文件内容或上游签名。
            c.st.audit(&c.user, &format!("s3.{action}"), &s.id, reason, &c.rid)
                .await?;
            result
        }
        _ => Err(Fault::absent()),
    }
}
