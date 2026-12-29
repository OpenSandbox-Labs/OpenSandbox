//! 管理端只下发摘要，不能指定 URL、宿主路径或命令行。Worker 仍须验证清单签名。
use super::policy::{Policy, sample};
use crate::{
    gateway::Call,
    model::*,
    store::{Store, audit_tx, env_or},
};
use serde_json::{Value as V, json};

pub(crate) async fn manage(c: &Call, path: &[&str], body: &V) -> Result<V> {
    let user = &c.user;
    user.operator()?;
    let db = &c.st.db;
    if c.method == "GET" && path.is_empty() {
        let pools:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'name',name,'policy',$1::jsonb||v.policy) FROM pools p JOIN distribution_policies v ON v.pool=p.id ORDER BY name").bind(json!(Policy::default())).fetch_all(db).await?;
        let nodes:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',n.id,'pool',n.pool,'mode',n.mode,'zone',coalesce(r.zone,''),'updated',coalesce(r.updated,0),'effective',coalesce(r.effective,'{}'),'stats',coalesce(r.stats,'{}')-'wgIp','paused',n.distribution_paused) FROM nodes n LEFT JOIN distribution_reports r ON r.node=n.id AND r.instance=n.instance ORDER BY n.id").fetch_all(db).await?;
        let commands:Vec<V>=sqlx::query_scalar("SELECT to_jsonb(c)-'owner' FROM distribution_commands c ORDER BY created DESC LIMIT 100").fetch_all(db).await?;
        return Ok(json!({"pools":pools,"nodes":nodes,"commands":commands}));
    }
    user.root()?;
    let mut tx = db.begin().await?;
    let result = match (c.method.as_str(), path) {
        ("PUT", ["pools", id]) => {
            let policy: Policy = serde_json::from_value(body.clone())
                .map_err(|_| Fault::bad("分发策略字段或类型无效"))?;
            if !policy.valid() {
                return Err(Fault::bad("百分比范围 1–100，上传并发 1–64，下载来源 1–16"));
            }
            let data = json!(policy);
            if sqlx::query("UPDATE pools SET distribution=$2 WHERE id=$1")
                .bind(id)
                .bind(&data)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                == 0
            {
                return Err(Fault::absent());
            }
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM nodes WHERE pool=$1 AND id=ANY($2)")
                    .bind(id)
                    .bind(&policy.seeds)
                    .fetch_one(&mut *tx)
                    .await?;
            if count != policy.seeds.len() as i64 {
                return Err(Fault::bad("种子节点须属于当前资源池且不能重复"));
            }
            audit_tx(
                &mut tx,
                user,
                "distribution.policy",
                id,
                &data.to_string(),
                &c.rid,
            )
            .await?;
            data
        }
        ("POST", ["nodes", node]) => {
            let action = body["action"].as_str().unwrap_or_default();
            let image = body["image"].as_str().unwrap_or_default();
            let scope = body["scope"].as_str().unwrap_or_default();
            let pair = super::check_digest(image).is_ok() && super::check_scope(scope).is_ok();
            let empty = body.get("image").is_none() && body.get("scope").is_none();
            if !match action {
                "preheat" => pair,
                "clean" => empty || pair,
                "stop" | "resume" => empty,
                _ => false,
            } {
                return Err(Fault::bad("分发操作或镜像范围无效"));
            }
            let paused = match action {
                "stop" => Some(true),
                "resume" => Some(false),
                _ => None,
            };
            if sqlx::query(
                "UPDATE nodes SET distribution_paused=coalesce($2,distribution_paused) WHERE id=$1",
            )
            .bind(node)
            .bind(paused)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 0
            {
                return Err(Fault::absent());
            }
            let id = random(16);
            sqlx::query("INSERT INTO distribution_commands(id,node,action,image,scope,created) VALUES($1,$2,$3,$4,$5,$6)").bind(&id).bind(node).bind(action).bind(image).bind(scope).bind(now()).execute(&mut *tx).await?;
            audit_tx(
                &mut tx,
                user,
                "distribution.command",
                node,
                &format!("{id} {action} {scope} {image}"),
                &c.rid,
            )
            .await?;
            json!({"id":id,"status":"queued"})
        }
        _ => return Err(Fault::absent()),
    };
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn tick(st: &Store) -> anyhow::Result<()> {
    let mut tx = st.db.begin().await?;
    let (data,health,mode,paused):(V,V,String,bool)=sqlx::query_as("SELECT v.policy,n.health,CASE WHEN p.mode='ready' THEN n.mode ELSE p.mode END,n.distribution_paused FROM nodes n JOIN pools p ON n.pool=p.id JOIN distribution_policies v ON v.pool=p.id WHERE n.id=$1 AND n.instance=$2 FOR SHARE OF n").bind(&st.node).bind(&st.instance).fetch_one(&mut *tx).await?;
    let policy: Policy = serde_json::from_value(data)?;
    let zone = env_or("OPENSANDBOX_DISTRIBUTION_ZONE", &crate::placement::region());
    let mut effective = policy.effective(&st.node, &zone, &mode, paused, &health, sample());
    // 接收端只允许同池、同区或双方都允许跨区的在线节点。读端无需开启上传，避免互相等待。
    let mut peers: std::collections::HashMap<String, Vec<std::net::Ipv4Addr>> =
        std::collections::HashMap::new();
    let mut readers = Vec::new();
    let mut identities = json!({});
    if effective["p2p"] == true {
        let rows: Vec<(String, bool, String, String, String, V)> = sqlx::query_as(
            "SELECT r.stats->>'wgIp',r.effective->>'uploads'='true',r.node,r.instance,r.zone,
                    coalesce(r.stats->'packs','[]'::jsonb)
             FROM nodes me JOIN nodes n ON n.pool=me.pool AND n.id<>me.id
             JOIN distribution_reports r ON r.node=n.id AND r.instance=n.instance
             WHERE me.id=$1 AND n.mode='ready' AND n.heartbeat>$2 AND r.updated>$2
             AND r.effective->>'p2p'='true' AND coalesce(r.stats->>'wgIp','')<>''
             AND (r.zone=$3 OR ($4 AND r.effective->>'crossZone'='true'))
             ORDER BY r.effective->>'seed'='true' DESC,n.id",
        )
        .bind(&st.node)
        .bind(now() - 15.)
        .bind(&zone)
        .bind(effective["crossZone"] == true)
        .fetch_all(&mut *tx)
        .await?;
        for (ip, uploads, node, instance, peer_zone, packs) in rows {
            let Ok(ip) = ip.parse::<std::net::Ipv4Addr>() else {
                continue;
            };
            if uploads {
                // 只把已校验并整包落盘的节点列为直传来源。未完成的分片仍由 Dragonfly 调度。
                for pack in packs.as_array().into_iter().flatten() {
                    if let (Some(domain), Some(id)) = (pack["scope"].as_str(), pack["id"].as_str())
                    {
                        let key = format!("/distribution/v2/{domain}/packs/{id}.erofs");
                        peers.entry(key).or_default().push(ip);
                    }
                }
            }
            readers.push(ip);
            // 将 WireGuard 来源地址绑定到本轮已批准的实例，重注册后旧签名不再有效。
            identities[ip.to_string()] = json!({"node":node,"instance":instance,"zone":peer_zone});
        }
    }
    effective["peers"] = json!(peers);
    effective["readers"] = json!(readers);
    effective["peerIdentities"] = identities;
    // 重启后接管未完成的幂等任务。压力期间跳过预热，暂停和清理仍可执行。
    let mut cmds:Vec<V>=sqlx::query_scalar("UPDATE distribution_commands c SET status='running',owner=$2 WHERE id IN (SELECT id FROM distribution_commands WHERE node=$1 AND status IN ('queued','running') AND (NOT $3 OR action<>'preheat') ORDER BY created LIMIT 16 FOR UPDATE SKIP LOCKED) RETURNING to_jsonb(c)").bind(&st.node).bind(&st.instance).bind(effective["paused"]==true).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    cmds.sort_by(|a, b| {
        a["created"]
            .as_f64()
            .partial_cmp(&b["created"].as_f64())
            .unwrap()
    });
    let result = super::maintenance(st, &effective, &cmds).await;
    // 对端列表仅供本轮传输使用，持久化每个节点的全量列表会产生平方级写入。
    effective.as_object_mut().unwrap().remove("peers");
    effective.as_object_mut().unwrap().remove("readers");
    effective.as_object_mut().unwrap().remove("peerIdentities");
    let mut stats = result
        .as_ref()
        .cloned()
        .unwrap_or_else(|_| json!({"failed":true}));
    let errors = stats
        .as_object_mut()
        .and_then(|s| s.remove("errors"))
        .unwrap_or_default();
    let mut tx = st.db.begin().await?;
    // 旧实例不能覆盖新 Worker 的缓存位置或任务结果。错误正文可能含后端地址，管理端只返回状态。
    sqlx::query("SELECT id FROM nodes WHERE id=$1 AND instance=$2 FOR SHARE")
        .bind(&st.node)
        .bind(&st.instance)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO distribution_reports(node,instance,zone,updated,effective,stats) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(node) DO UPDATE SET instance=$2,zone=$3,updated=$4,effective=$5,stats=$6").bind(&st.node).bind(&st.instance).bind(zone).bind(now()).bind(effective).bind(stats).execute(&mut *tx).await?;
    for cmd in cmds {
        let id = cmd["id"].as_str().unwrap();
        let status = if result.is_err() || errors.get(id).is_some() {
            "failed"
        } else {
            "succeeded"
        };
        sqlx::query("UPDATE distribution_commands SET status=$1 WHERE id=$2 AND owner=$3")
            .bind(status)
            .bind(id)
            .bind(&st.instance)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    result.map(|_| ())
}

pub(crate) struct OriginLease {
    st: Store,
    id: String,
}

impl Drop for OriginLease {
    fn drop(&mut self) {
        let st = self.st.clone();
        let id = self.id.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = sqlx::query("DELETE FROM distribution_leases WHERE id=$1")
                    .bind(id)
                    .execute(&st.db)
                    .await;
            });
        }
    }
}

// 仅在准入时短暂锁定共享令牌桶。下载和等待均不持有数据库连接，失败请求也计入流量。
pub(crate) async fn origin_lease(st: &Store, bytes: u64) -> anyhow::Result<OriginLease> {
    let concurrency = env_or("OPENSANDBOX_ORIGIN_CONCURRENCY", "32").parse::<i64>()?;
    let rate = env_or("OPENSANDBOX_ORIGIN_MIBPS", "512").parse::<u32>()? as f64 * MIB as f64;
    anyhow::ensure!(concurrency > 0 && rate > 0., "回源预算必须为正");
    let id = random(16);
    loop {
        let mut tx = st.db.begin().await?;
        let (balance, updated): (f64, f64) = sqlx::query_as(
            "SELECT available,updated FROM distribution_origin WHERE singleton FOR UPDATE",
        )
        .fetch_one(&mut *tx)
        .await?;
        let ts: f64 = sqlx::query_scalar("SELECT extract(epoch from clock_timestamp())::float8")
            .fetch_one(&mut *tx)
            .await?;
        let available = (balance + (ts - updated).max(0.) * rate).min(rate);
        sqlx::query("DELETE FROM distribution_leases WHERE expires<=$1")
            .bind(ts)
            .execute(&mut *tx)
            .await?;
        let active: i64 = sqlx::query_scalar("SELECT count(*) FROM distribution_leases")
            .fetch_one(&mut *tx)
            .await?;
        // 超过一秒预算的单个 Range 可在满桶时取走，欠额在后续请求中扣回。
        let missing = (bytes as f64).min(rate) - available;
        if active < concurrency && missing <= 0. {
            sqlx::query("UPDATE distribution_origin SET available=$1,updated=$2 WHERE singleton")
                .bind(available - bytes as f64)
                .bind(ts)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO distribution_leases VALUES($1,$2)")
                .bind(&id)
                .bind(ts + 120.)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(OriginLease { st: st.clone(), id });
        }
        tx.commit().await?;
        tokio::time::sleep(std::time::Duration::from_secs_f64(
            (missing / rate).clamp(0.05, 1.),
        ))
        .await;
    }
}
