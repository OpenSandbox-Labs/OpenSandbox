//! 按会话统计交给代理的有效载荷，不包含 TLS、报头或内核重传。
use crate::{model::*, store::Store};
use serde_json::{Value, json};

pub const UP: &str = "uploadBytesPerSecond";
pub const DOWN: &str = "downloadBytesPerSecond";

fn key(st: &Store, team: &str, sid: &str) -> String {
    st.key(&format!("egress:{team}:{sid}"))
}

// Redis 时间让同一会话的并发连接共用一个发送进度，两个方向各自排队。
// 计数在排队时记入，取消传输不回滚，不能作为对端已收字节数或计费凭据。
const RESERVE: &str = r#"
local key, direction = KEYS[1], ARGV[1]
local bytes, rate = tonumber(ARGV[2]), tonumber(ARGV[3])
local delay = 0
if rate > 0 then
    local time = redis.call('TIME')
    local now = time[1]*1000000 + time[2]
    local field = direction .. 'Until'
    local last = tonumber(redis.call('HGET',key,field) or '0')
    local finish = math.max(last,now) + math.ceil(bytes*1000000/rate)
    redis.call('HSET',key,field,string.format('%.0f',finish))
    delay = math.ceil((finish-now)/1000)
    redis.call('HINCRBY',key,'throttleMillis',delay)
end
redis.call('HINCRBY',key,direction,bytes)
redis.call('EXPIRE',key,604800)
return delay
"#;

pub(crate) async fn charge(
    (st, team, sid): &(Store, String, String),
    net: &Value,
    upload: bool,
    bytes: usize,
) -> Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    let (direction, limit) = if upload {
        ("uploadedBytes", UP)
    } else {
        ("downloadedBytes", DOWN)
    };
    let delay = redis::Script::new(RESERVE)
        .key(key(st, team, sid))
        .arg(direction)
        .arg(bytes)
        .arg(net[limit].as_u64().unwrap_or_default())
        .invoke_async::<u64>(&mut st.redis.clone())
        .await?;
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    Ok(())
}

pub(crate) async fn diagnostics(st: &Store, user: &User, sid: &str) -> Result<Value> {
    let s = st.get(&user.team, sid).await?;
    if s.cfg.warm.is_some() || !user.visible(&s.cfg.exclusive) {
        return Err(Fault::absent());
    }
    let net = &s.cfg.network;
    let proxy = net["_proxy"] == true;
    let mut result = json!({
        "state":s.state, "sleepMode":s.light_sleep.then_some("light"),
        "nativePolicy": net.get("transparent"),
        "mode": if proxy && net.get("transparent").is_some() {"hybrid"} else if proxy {"proxy"} else if net.get("transparent").is_some() {"transparent"} else {"isolated"},
        "uploadBytesPerSecond":net[UP],"downloadBytesPerSecond":net[DOWN],
        "uploadedBytes":null,"downloadedBytes":null,"throttleMillis":null,
        "recent":[]
    });
    if proxy {
        let counts: std::collections::HashMap<String, u64> = redis::cmd("HGETALL")
            .arg(key(st, &user.team, sid))
            .query_async(&mut st.redis.clone())
            .await?;
        for field in ["uploadedBytes", "downloadedBytes", "throttleMillis"] {
            result[field] = json!(counts.get(field).copied().unwrap_or_default());
        }
    }
    if proxy || net.get("transparent").is_some() {
        // 复用代理已有的脱敏事件，不返回策略密文、请求路径或请求头。
        let events: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('ts',ts,'action',action,'state',state)
            FROM events WHERE team=$1 AND sid=$2 AND action IN ('outbound_allowed','outbound_refused','native_policy_update') ORDER BY ts DESC LIMIT 20")
            .bind(&user.team).bind(sid).fetch_all(&st.db).await?;
        result["recent"] = json!(events);
    }
    Ok(result)
}
