//! 邮箱登录。Gmail 连接只使用固定 TLS 目的地，租户不能指定中继或邮件内容。
use crate::{auth, model::*, pools, store::*};
use hmac::{Hmac, Mac};
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    transport::smtp::authentication::Credentials,
};
use rand::{Rng, rngs::OsRng};
use serde_json::{Value as V, json};
use std::{net::IpAddr, time::Duration};

type Smtp = AsyncSmtpTransport<Tokio1Executor>;
const LIFE: u64 = 300;
const RESEND: u64 = 60;
const ATTEMPTS: u32 = 5;

pub fn email(b: &V) -> Result<String> {
    let v = label(b, "email", 254)?.to_ascii_lowercase();
    let addr = v
        .parse::<Address>()
        .map_err(|_| Fault::bad("邮箱地址格式无效"))?;
    if !v.is_ascii()
        || addr.user().len() > 64
        || !addr.domain().contains('.')
        || addr.domain().starts_with('[')
    {
        return Err(Fault::bad("请输入有效邮箱地址"));
    }
    Ok(v)
}
fn smtp_error() -> Fault {
    Fault::new(
        503,
        "smtp",
        "邮件服务暂不可用，请检查 Gmail 发件配置或稍后重试",
    )
}
fn timeout() -> Fault {
    Fault::new(504, "smtp_timeout", "连接邮件服务超时")
}

async fn config(st: &Store) -> Result<V> {
    let cfg: Option<V> = sqlx::query_scalar("SELECT data FROM settings WHERE name='mailer'")
        .fetch_optional(&st.db)
        .await?;
    Ok(cfg.unwrap_or(json!({"configured":false})))
}

fn transport(st: &Store, addr: &str, password: &str) -> Result<Smtp> {
    // 仅独立验收空间允许测试接收器。正常命名空间无法切换到明文 SMTP。
    if st.ns.starts_with("opensandbox_test_") {
        let p = port("OPENSANDBOX_TEST_SMTP", 0);
        if p == 0 || !addr.ends_with(".test") {
            return Err(smtp_error());
        }
        return Ok(Smtp::builder_dangerous("127.0.0.1")
            .port(p)
            .timeout(Some(Duration::from_secs(3)))
            .build());
    }
    Ok(Smtp::relay("smtp.gmail.com")
        .map_err(|_| smtp_error())?
        .port(465)
        .credentials(Credentials::new(addr.to_owned(), password.to_owned()))
        .timeout(Some(Duration::from_secs(8)))
        .build())
}

fn sender(st: &Store, row: &V) -> Result<(String, Smtp)> {
    let addr = row["email"].as_str().ok_or_else(smtp_error)?;
    let data =
        hex::decode(row["_sealed"].as_str().ok_or_else(smtp_error)?).map_err(|_| smtp_error())?;
    let pass = pools::open(st, &format!("gmail:{addr}"), &data).map_err(|_| smtp_error())?;
    Ok((addr.to_string(), transport(st, addr, &pass)?))
}

async fn deliver(
    st: &Store,
    addr: &str,
    smtp: Smtp,
    to: &str,
    subject: &str,
    content: String,
) -> Result<()> {
    if st.ns.starts_with("opensandbox_test_") && !to.ends_with(".test") {
        return Err(smtp_error());
    }
    let msg = Message::builder()
        .from(addr.parse().map_err(|_| smtp_error())?)
        .to(to.parse().map_err(|_| smtp_error())?)
        .subject(subject)
        .body(content)
        .map_err(|_| smtp_error())?;
    tokio::time::timeout(Duration::from_secs(14), smtp.send(msg))
        .await
        .map_err(|_| timeout())?
        .map_err(|_| smtp_error())?;
    Ok(())
}

pub async fn invitation(st: &Store, team: &str, addr: &str, until: f64) -> Result<()> {
    let (from, smtp) = sender(st, &config(st).await?)?;
    // 邀请与 OTP 使用不同的预算。收件人、空间和发件通道同时限流，多副本不能各自重发。
    let issued = redis::Script::new(r#"
        if redis.call('EXISTS',KEYS[1])==1 then return 0 end
        if tonumber(redis.call('GET',KEYS[2]) or 0)>=25 or tonumber(redis.call('GET',KEYS[3]) or 0)>=30 then return 0 end
        redis.call('SET',KEYS[1],'1','EX',60)
        if redis.call('INCR',KEYS[2])==1 then redis.call('EXPIRE',KEYS[2],3600) end
        if redis.call('INCR',KEYS[3])==1 then redis.call('EXPIRE',KEYS[3],60) end
        return 1"#)
        .key(st.key(&format!("{{invite}}:recipient:{}",mac(st,addr))))
        .key(st.key(&format!("{{invite}}:team:{team}")))
        .key(st.key("{invite}:all"))
        .invoke_async::<i32>(&mut st.redis.clone()).await?;
    if issued != 1 {
        return Err(Fault::new(
            429,
            "invite_limit",
            "邀请邮件发送过于频繁，请稍后重试",
        ));
    }
    // 只发送固定通知。没有可转交的入组令牌，不接受用户自填的邮件正文或跳转地址。
    deliver(st,&from,smtp,addr,"OpenSandbox 工作区邀请",format!(
        "你收到了一份 OpenSandbox 工作区邀请。\n\n请使用收件邮箱登录 OpenSandbox，在「工作区成员」的「收到的邀请」中核对工作区和角色，确认后加入。\n\n邀请到期时间为 {}。如果你不认识邀请人，请忽略此邮件。",iso(until))).await
}

pub async fn manage(st: &Store, u: &User, op: &str, b: &V, rid: &str) -> Result<V> {
    u.root()?;
    match op {
        "show" => return Ok(public(config(st).await?)),
        "configure" => {
            let addr = email(b)?;
            let pass: String = label(b, "appPassword", 64)?.split_whitespace().collect();
            if pass.len() != 16 || !pass.bytes().all(|x| x.is_ascii_alphanumeric()) {
                return Err(Fault::bad("请填写 Google 生成的 16 位应用专用密码"));
            }
            // 只有认证通过的配置才能替换现网凭证。网络等待发生在数据库事务之前。
            let smtp = transport(st, &addr, &pass)?;
            if !tokio::time::timeout(Duration::from_secs(12), smtp.test_connection())
                .await
                .map_err(|_| timeout())?
                .map_err(|_| smtp_error())?
            {
                return Err(smtp_error());
            }
            let data = json!({"configured":true,"email":addr,"updatedAt":now(),
                "_sealed":hex::encode(pools::seal(st,&format!("gmail:{addr}"),&pass)?)});
            let mut tx = st.db.begin().await?;
            sqlx::query("INSERT INTO settings VALUES('mailer',$1) ON CONFLICT(name) DO UPDATE SET data=EXCLUDED.data")
             .bind(&data).execute(&mut *tx).await?;
            audit_tx(
                &mut tx,
                u,
                "mailer.configure",
                "gmail",
                "已通过 SMTP 认证",
                rid,
            )
            .await?;
            tx.commit().await?;
            return Ok(public(data));
        }
        "test" => {
            let (addr, smtp) = sender(st, &config(st).await?)?;
            deliver(
                st,
                &addr,
                smtp,
                &addr,
                "OpenSandbox 发信测试",
                "OpenSandbox 沙箱服务的 Gmail SMTP 连接测试成功。".into(),
            )
            .await?;
            st.audit(u, "mailer.test", "gmail", "测试邮件已提交", rid)
                .await?;
        }
        "remove" => {
            let mut tx = st.db.begin().await?;
            sqlx::query("DELETE FROM settings WHERE name='mailer'")
                .execute(&mut *tx)
                .await?;
            audit_tx(
                &mut tx,
                u,
                "mailer.remove",
                "gmail",
                "停用邮件登录发信",
                rid,
            )
            .await?;
            tx.commit().await?;
        }
        _ => return Err(Fault::absent()),
    }
    Ok(json!({"ok":true}))
}

// Redis 只存短期挑战与带密钥的摘要。单邮箱、来源地址和全局发信量在所有 API 副本间共同限流。
const START: &str = r#"
if redis.call('EXISTS', KEYS[2])==1 then return 0 end
for i=3,5 do
 if tonumber(redis.call('GET',KEYS[i]) or 0)>=tonumber(ARGV[i+2]) then return 0 end
end
for i=3,5 do
 if redis.call('INCR',KEYS[i])==1 then redis.call('EXPIRE',KEYS[i],i==3 and 3600 or 60) end
end
redis.call('SET',KEYS[2],ARGV[1],'EX',ARGV[4])
redis.call('HSET',KEYS[1],'id',ARGV[1],'mac',ARGV[2],'wrong',0)
redis.call('EXPIRE',KEYS[1],ARGV[3])
return 1
"#;
const FINISH: &str = r#"
if redis.call('HGET',KEYS[1],'id')~=ARGV[1] then return 0 end
if redis.call('HGET',KEYS[1],'mac')==ARGV[2] then redis.call('DEL',KEYS[1]); return 1 end
if redis.call('HINCRBY',KEYS[1],'wrong',1)>=tonumber(ARGV[3]) then redis.call('DEL',KEYS[1]) end
return 0
"#;

fn mac(st: &Store, value: &str) -> String {
    let mut state = Hmac::<sha2::Sha256>::new_from_slice(st.signer.as_bytes()).unwrap();
    state.update(format!("otp:{}:{value}", st.ns).as_bytes());
    hex::encode(state.finalize().into_bytes())
}
fn key(st: &Store, email: &str) -> String {
    st.key(&format!("{{otp}}:{}", mac(st, email)))
}

// 每次重新配置会重新封装密码，随机 nonce 让相同密码也产生新版本。停用或轮换后旧邮件立即失效。
fn challenge_mac(st: &Store, row: &V, addr: &str, id: &str, code: &str) -> String {
    let revision = row["_sealed"].as_str().unwrap_or_default();
    mac(st, &format!("{addr}:{id}:{code}:{revision}"))
}

pub async fn request(st: &Store, b: &V, ip: IpAddr) -> Result<V> {
    let addr = email(b)?;
    let row = config(st).await?;
    let (from, smtp) = sender(st, &row)?;
    let id = random(18);
    let code = format!("{:06}", OsRng.gen_range(0..1_000_000u32));
    let k = key(st, &addr);
    let wait = format!("{k}:wait");
    let mut rc = st.redis.clone();
    let issued: i32 = redis::Script::new(START)
        .key(&k)
        .key(&wait)
        .key(format!("{k}:hour"))
        .key(st.key(&format!("{{otp}}:source:{}", mac(st, &ip.to_string()))))
        .key(st.key("{otp}:total"))
        .arg(&id)
        .arg(challenge_mac(st, &row, &addr, &id, &code))
        .arg(LIFE)
        .arg(RESEND)
        .arg(8)
        .arg(30)
        .arg(150)
        .invoke_async(&mut rc)
        .await?;
    if issued != 1 {
        return Err(Fault::new(429, "otp_limit", "验证码请求频繁，请稍后再试"));
    }
    let result=deliver(st,&from,smtp,&addr,"OpenSandbox 沙箱登录验证码",
        format!("你的登录验证码是\n\n{code}\n\n请在 5 分钟内使用。请勿向任何人提供此验证码。如非本人操作，请忽略本邮件。")).await;
    if let Err(err) = result {
        // 投递失败不锁死收件人。保留批量限速，避免失效凭证引发对 SMTP 服务的重试风暴。
        redis::Script::new("if redis.call('GET',KEYS[2])==ARGV[1] then redis.call('DEL',KEYS[1],KEYS[2]) end return 1")
          .key(&k).key(&wait).arg(&id).invoke_async::<i32>(&mut rc).await?;
        return Err(err);
    }
    Ok(json!({"challengeID":id,"expiresIn":LIFE,"resendAfter":RESEND}))
}

pub async fn verify(st: &Store, b: &V, rid: &str) -> Result<V> {
    let addr = email(b)?;
    let id = label(b, "challengeID", 64)?;
    let code = label(b, "code", 6)?;
    let row = config(st).await?;
    let ok: i32 = redis::Script::new(FINISH)
        .key(key(st, &addr))
        .arg(id)
        .arg(challenge_mac(st, &row, &addr, id, code))
        .arg(ATTEMPTS)
        .invoke_async(&mut st.redis.clone())
        .await?;
    if ok != 1 {
        return Err(Fault::new(401, "otp", "验证码错误或已失效"));
    }
    let (account, team) = crate::workspace::personal(st, &addr, None, rid).await?;
    let u = auth::user(st, &team, &account, "tenant").await?;
    st.audit(&u, "login", &account, "邮箱验证通过", rid).await?;
    auth::issue(st, &u, false).await
}
