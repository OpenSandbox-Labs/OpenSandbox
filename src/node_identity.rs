//! 受信执行机直连。管理员指定公钥和端口，Worker 不能通过心跳改变调度地址。
use crate::{gateway::Call, model::*, store::*, worker::Worker};
use openssl::{
    pkey::{Id, PKey, Private},
    sign::{Signer, Verifier},
};
use serde_json::{Value as V, json};
use std::{env, time::Duration};

pub async fn list(c: &Call) -> Result<V> {
    c.user.root()?;
    let rows:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('node',node,'pool',pool,'port',port,'revoked',revoked,'lastMs',last_ms,'publicKey',public_key) FROM node_identities ORDER BY node").fetch_all(&c.st.db).await?;
    Ok(json!(rows))
}

pub async fn manage(c: &Call, node: &str, b: &V) -> Result<V> {
    c.user.root()?;
    if !safe_id(node) {
        return Err(Fault::bad("节点标识无效"));
    }
    let mut tx = c.st.db.begin().await?;
    let revoke = c.method == "DELETE";
    if revoke {
        if sqlx::query("UPDATE node_identities SET revoked=true WHERE node=$1")
            .bind(node)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Fault::absent());
        }
        sqlx::query("UPDATE nodes SET heartbeat=0 WHERE id=$1")
            .bind(node)
            .execute(&mut *tx)
            .await?;
    } else {
        let key = label(b, "publicKey", 64)?.to_ascii_lowercase();
        let pool = label(b, "pool", 80)?;
        let port = b["port"]
            .as_u64()
            .filter(|v| (1..=65535).contains(v))
            .ok_or_else(|| Fault::bad("节点端口无效"))? as i32;
        if key.len() != 64 || hex::decode(&key).is_err() {
            return Err(Fault::bad("需要 Ed25519 公钥"));
        }
        // 新增或换钥必须等原进程释放任期，防止仍走旧心跳的节点绕开撤销。
        let available: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
                .bind(c.st.key(node))
                .fetch_one(&mut *tx)
                .await?;
        if !available {
            return Err(Fault::conflict("请先停止原节点"));
        }
        let changed = sqlx::query(
            "INSERT INTO node_identities(node,public_key,pool,port)
          SELECT $1,$2,id,$4 FROM pools WHERE id=$3 AND kind IN ('gvisor','kubernetes')
          ON CONFLICT(node) DO UPDATE SET public_key=$2,pool=$3,port=$4,revoked=false
          WHERE node_identities.public_key<>$2 OR NOT node_identities.revoked",
        )
        .bind(node)
        .bind(&key)
        .bind(pool)
        .bind(port)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|d| d.is_unique_violation())
            {
                Fault::conflict("公钥已分配")
            } else {
                e.into()
            }
        })?;
        if changed.rows_affected() != 1 {
            return Err(Fault::conflict("资源池不可用或需要更换已撤销公钥"));
        }
    }
    audit_tx(
        &mut tx,
        &c.user,
        if revoke {
            "worker.revoke"
        } else {
            "worker.authorize"
        },
        node,
        "Ed25519",
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"node":node,"revoked":revoke}))
}

fn private_key() -> Result<PKey<Private>> {
    PKey::private_key_from_pem(secret("node.pem")?.as_bytes())
        .ok()
        .filter(|key| key.id() == Id::ED25519)
        .ok_or_else(Fault::denied)
}

pub async fn check_claim(st: &Store, tx: &mut Tx<'_>) -> Result<()> {
    let row:Option<(String,bool)>=sqlx::query_as("SELECT i.public_key,NOT i.revoked AND i.pool=n.pool AND i.port=n.port FROM node_identities i JOIN nodes n ON i.node=n.id WHERE i.node=$1 FOR UPDATE OF i").bind(&st.node).fetch_optional(&mut **tx).await?;
    match (row, env::var_os("OPENSANDBOX_REGISTRY_URL")) {
        (None, None) => Ok(()),
        (Some((key, true)), Some(_))
            if hex::encode(
                private_key()?
                    .raw_public_key()
                    .map_err(|_| Fault::denied())?,
            ) == key =>
        {
            Ok(())
        }
        _ => Err(Fault::denied()),
    }
}

pub async fn renew(w: &Worker, conn: &mut sqlx::PgConnection) -> Result<bool> {
    let Some(base) = env::var_os("OPENSANDBOX_REGISTRY_URL") else {
        return Ok(false);
    };
    // 保留原持锁连接的存活检查。API 暂时切换副本不应导致执行机立即退出。
    sqlx::query("SELECT 1").execute(&mut *conn).await?;
    let st = &w.st;
    let body = serde_json::to_vec(
        &json!({"namespace":st.ns,"node":st.node,"instance":st.instance,"ms":(now()*1000.) as i64,"health":w.health()?}),
    )?;
    let key = private_key()?;
    let sig = Signer::new_without_digest(&key)
        .and_then(|mut signer| signer.sign_oneshot_to_vec(&body))
        .map_err(|_| Fault::denied())?;
    let url = format!(
        "{}/internal/node-lease",
        base.to_str()
            .ok_or_else(Fault::denied)?
            .trim_end_matches('/')
    );
    for _ in 0..2 {
        if let Ok(r) = st
            .http
            .post(&url)
            .timeout(Duration::from_secs(2))
            .header("x-opensandbox-signature", hex::encode(&sig))
            .body(body.clone())
            .send()
            .await
        {
            if r.status().is_success() {
                return Ok(true);
            }
            if r.status().is_client_error() {
                return Err(Fault::denied());
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err(Fault::worker("节点注册服务不可达"))
}

pub async fn accept(st: &Store, sig: &str, raw: &[u8]) -> Result<V> {
    if raw.len() > 65536 || sig.len() != 128 {
        return Err(Fault::denied());
    }
    let b: V = serde_json::from_slice(raw)?;
    let node = label(&b, "node", 80)?;
    let instance = label(&b, "instance", 80)?;
    let ms = b["ms"].as_i64().ok_or_else(Fault::denied)?;
    if b["namespace"] != st.ns
        || !b["health"].is_object()
        || ms.abs_diff((now() * 1000.) as i64) > 10000
    {
        return Err(Fault::denied());
    }
    let mut tx = st.db.begin().await?;
    let key:String=sqlx::query_scalar("SELECT public_key FROM node_identities WHERE node=$1 AND NOT revoked AND last_ms<$2 FOR UPDATE").bind(node).bind(ms).fetch_optional(&mut *tx).await?.ok_or_else(Fault::denied)?;
    let pk = PKey::public_key_from_raw_bytes(
        &hex::decode(key).map_err(|_| Fault::denied())?,
        Id::ED25519,
    )
    .map_err(|_| Fault::denied())?;
    let signature = hex::decode(sig).map_err(|_| Fault::denied())?;
    if !Verifier::new_without_digest(&pk)
        .and_then(|mut v| v.verify_oneshot(&signature, raw))
        .unwrap_or(false)
    {
        return Err(Fault::denied());
    }
    // 任期、授权与时间戳在同一个事务里核对，跨 API 副本并发重放只能成功一次。
    let changed = sqlx::query(
        "UPDATE nodes n SET heartbeat=$1,health=$2 FROM node_identities i
       WHERE n.id=$3 AND n.instance=$4 AND i.node=n.id AND i.pool=n.pool AND i.port=n.port
       AND (n.heartbeat=0 OR n.heartbeat>$1-15)",
    )
    .bind(now())
    .bind(&b["health"])
    .bind(node)
    .bind(instance)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(Fault::denied());
    }
    sqlx::query("UPDATE node_identities SET last_ms=$2 WHERE node=$1")
        .bind(node)
        .bind(ms)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(json!({"node":node}))
}
