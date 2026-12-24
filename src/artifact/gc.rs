//! 独占制品桶的离线回收。数据库引用、索引、整桶分页全部成功后才允许删除。
use super::*;
use crate::model::safe_id;
use serde::Deserialize;
use serde_json::{Value as V, json};
use sqlx::{Connection, PgConnection};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    #[serde(default)]
    contents: Vec<Item>,
    is_truncated: bool,
    next_continuation_token: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    key: String,
    size: u64,
    last_modified: String,
    #[serde(rename = "ETag")]
    etag: String,
}

fn eligible(key: &str) -> bool {
    let parts = key.split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["blocks", "v1", sha] => {
            sha.len() == 64
                && sha
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }
        ["snapshots", id, "work.enc" | "memory.enc" | "manifest"] => safe_id(id),
        ["checkpoints", id, g, "work.enc" | "memory.enc" | "manifest"] => {
            safe_id(id) && g.parse::<u64>().is_ok_and(|v| v.to_string() == *g)
        }
        _ => false,
    }
}

async fn list(prefix: &str, items: &mut BTreeMap<String, Item>) -> Result<()> {
    let mut query = String::new();
    let mut seen = BTreeSet::new();
    loop {
        let q = format!(
            "{query}list-type=2&max-keys=1000&prefix={}",
            encode(prefix, false)
        );
        let res = signed(Method::GET, "", &digest([]), &q)?
            .send()
            .await?
            .error_for_status()?;
        let page: Page = quick_xml::de::from_reader(res.bytes().await?.as_ref())?;
        for item in page.contents {
            ensure!(
                item.key.starts_with(prefix) && items.insert(item.key.clone(), item).is_none(),
                "制品分页异常"
            );
        }
        if !page.is_truncated {
            break;
        }
        let token = page
            .next_continuation_token
            .ok_or_else(|| anyhow::anyhow!("缺失翻页标记"))?;
        ensure!(
            !token.is_empty() && seen.insert(token.clone()),
            "重复翻页标记"
        );
        query = format!("continuation-token={}&", encode(&token, false));
    }
    Ok(())
}

fn mark(index: &[u8], count: u64, live: &mut BTreeSet<String>) -> Result<()> {
    ensure!(
        count > 0 && index.len() % 32 == 16 && (index.len() / 32) as u64 == count,
        "增量索引长度异常"
    );
    for sha in index[16..].chunks_exact(32) {
        live.insert(format!("blocks/v1/{}", hex::encode(sha)));
    }
    Ok(())
}

async fn protect(prefix: &str, h: &V, live: &mut BTreeSet<String>) -> Result<()> {
    if h.is_null() {
        return Ok(());
    }
    ensure!(
        h["manifest"].is_string() && h["work.enc"].is_string(),
        "快照摘要不完整"
    );
    for part in ["manifest", "work.enc", "memory.enc"] {
        if !h[part].is_null() {
            ensure!(h[part].is_string(), "快照摘要格式错误");
            live.insert(format!("{prefix}/{part}"));
        }
    }
    ensure!(
        h.as_object()
            .is_some_and(|fields| fields.keys().all(|k| matches!(
                k.as_str(),
                "manifest" | "work.enc" | "memory.enc" | "recoveryDomain" | "blocksV1"
            ))),
        "未知快照布局"
    );
    if h["blocksV1"].is_null() {
        return Ok(());
    }
    let parts = h["blocksV1"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("索引格式错误"))?;
    ensure!(
        parts.contains_key("work.enc")
            && parts.contains_key("memory.enc") == h["memory.enc"].is_string(),
        "索引不完整"
    );
    for (part, info) in parts {
        ensure!(
            matches!(part.as_str(), "work.enc" | "memory.enc"),
            "未知索引类型"
        );
        let sha = info["sha"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少索引摘要"))?;
        let count = info["blocks"].as_u64().unwrap_or_default();
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("index");
        get_limited_async(&format!("{prefix}/{part}"), &path, sha, 64 * 1024 * 1024).await?;
        mark(&std::fs::read(path)?, count, live)?;
    }
    Ok(())
}

fn plan(
    items: &BTreeMap<String, Item>,
    live: &BTreeSet<String>,
    cutoff: i64,
) -> Result<BTreeMap<String, (u64, String, String)>> {
    ensure!(
        live.iter().all(|k| items.contains_key(k)),
        "在用对象缺失，停止回收"
    );
    let mut out = BTreeMap::new();
    for (key, item) in items {
        if eligible(key)
            && !live.contains(key)
            && chrono::DateTime::parse_from_rfc3339(&item.last_modified)?.timestamp() < cutoff
        {
            ensure!(!item.etag.is_empty(), "对象缺少 ETag");
            out.insert(
                key.clone(),
                (item.size, item.etag.clone(), item.last_modified.clone()),
            );
        }
    }
    Ok(out)
}

async fn delete_if_match(key: &str, etag: &str) -> Result<()> {
    // 部分 MinIO 版本会忽略 DELETE 的 If-Match。离线独占锁内先核对当前 ETag。
    let head = request(Method::HEAD, key, &digest([]))?.send().await?;
    ensure!(
        head.status() == 200 && head.headers().get("etag").is_some_and(|v| v == etag),
        "制品已变化，停止回收"
    );
    let res = request(Method::DELETE, key, &digest([]))?
        .header("if-match", etag)
        .send()
        .await?;
    ensure!(res.status().is_success(), "条件删除失败，停止回收");
    Ok(())
}

pub(super) async fn run(args: &[String]) -> Result<()> {
    println!("{}", collect(args, || chrono::Utc::now().timestamp()).await?);
    Ok(())
}

// 仅内部传入时钟以验证保留期边界，命令行不提供缩短保留期的入口。
async fn collect(args: &[String], now: fn() -> i64) -> Result<V> {
    let online = args.first().is_some_and(|s| s == "--online");
    let args = if online { &args[1..] } else { args };
    let apply = match args {
        [] => None,
        [flag, sha] if flag == "--apply" => Some(sha),
        _ => anyhow::bail!("artifact gc [--online] [--apply PLAN_SHA256]"),
    };
    let ns = store::scope();
    let bucket = store::env_or("OPENSANDBOX_ARTIFACT_BUCKET", "opensandbox");
    ensure!(
        ns.starts_with("opensandbox")
            && ns.len() <= 42
            && ns
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "命名空间无效"
    );
    ensure!(
        env::var("OPENSANDBOX_GC_EXCLUSIVE").ok() == Some(format!("{bucket}/{ns}")),
        "必须明确确认专属桶与命名空间"
    );
    let mut db = PgConnection::connect(&env::var("OPENSANDBOX_DATABASE_URL")?).await?;
    let mut tx = db.begin().await?;
    // 只允许读取已确认的主库状态，避免副本延迟把在用快照误判为孤儿。
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED, READ WRITE")
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("SET LOCAL search_path TO {ns}"))
        .execute(&mut *tx)
        .await?;
    let mut live = BTreeSet::new();
    let mut items = BTreeMap::new();
    if online {
        // 先列举再读主库。快照 ID 在上传前已提交且永不复用，创建中、删除中也一律保护。
        // 检查点代次与内容寻址块会复用，在线模式绝不扫描或删除它们。
        list("snapshots/", &mut items).await?;
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM objects WHERE kind='snapshot'")
            .fetch_all(&mut *tx)
            .await?;
        let ids = ids.into_iter().collect::<BTreeSet<_>>();
        items.retain(|key, _| {
            key.strip_prefix("snapshots/")
                .and_then(|s| s.split_once('/'))
                .is_some_and(|(id, _)| !ids.contains(id))
        });
    } else {
        sqlx::query("LOCK TABLE nodes,sessions,objects IN ACCESS EXCLUSIVE MODE NOWAIT")
            .execute(&mut *tx)
            .await?;
        let busy:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM nodes WHERE heartbeat>extract(epoch from clock_timestamp())-120) OR EXISTS(SELECT 1 FROM objects WHERE kind='snapshot' AND data->>'status'='creating')").fetch_one(&mut *tx).await?;
        ensure!(!busy, "存在活跃节点或正在发布的快照");
        let mut local_only = BTreeSet::new();
        let rows: Vec<(String, V)> = sqlx::query_as("SELECT id,doc FROM sessions")
            .fetch_all(&mut *tx)
            .await?;
        for (id, doc) in rows {
            ensure!(safe_id(&id) && doc["id"] == id, "会话记录异常");
            let generation = doc["generation"]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("缺少会话代次"))?;
            if let Some(points) = doc["points"].as_array() {
                for p in points {
                    let g = p["generation"]
                        .as_u64()
                        .ok_or_else(|| anyhow::anyhow!("缺少恢复点代次"))?;
                    protect(&format!("checkpoints/{id}/{g}"), &p["hashes"], &mut live).await?;
                }
            }
            if doc["checkpoint_hashes"].is_null() {
                local_only.insert(format!("checkpoints/{id}/{generation}"));
            }
            protect(
                &format!("checkpoints/{id}/{generation}"),
                &doc["checkpoint_hashes"],
                &mut live,
            )
            .await?;
        }
        let rows: Vec<(String, V)> =
            sqlx::query_as("SELECT id,data FROM objects WHERE kind='snapshot'")
                .fetch_all(&mut *tx)
                .await?;
        for (id, data) in rows {
            ensure!(safe_id(&id), "快照记录异常");
            if data["_hashes"].is_null() {
                local_only.insert(format!("snapshots/{id}"));
            }
            protect(&format!("snapshots/{id}"), &data["_hashes"], &mut live).await?;
        }
        for prefix in ["blocks/v1/", "snapshots/", "checkpoints/"] {
            list(prefix, &mut items).await?
        }
        ensure!(
            !items.keys().any(|k| k
                .rsplit_once('/')
                .is_some_and(|(prefix, _)| local_only.contains(prefix))),
            "数据库缺少对应远端摘要，停止回收"
        );
    }
    let candidates = plan(&items, &live, now() - 86400)?;
    let token = digest(serde_json::to_vec(&(
        online,
        &ns,
        &bucket,
        env::var(ENDPOINT)?,
        &candidates,
    ))?);
    if let Some(expected) = apply {
        ensure!(*expected == token, "回收计划已变化，请重新盘点");
        for (key, (_, etag, _)) in &candidates {
            // 中断后下轮重新盘点。删除前确认锁仍有效，并拒绝覆盖同名新对象。
            sqlx::query("SELECT 1").execute(&mut *tx).await?;
            delete_if_match(key, etag).await?;
        }
    }
    tx.commit().await?;
    Ok(json!({"online":online,"applied":apply.is_some(),"plan":token,"live":live.len(),"count":candidates.len(),"bytes":candidates.values().map(|v|v.0).sum::<u64>(),"objects":candidates.keys().collect::<Vec<_>>()}))
}

#[cfg(test)]
#[path = "../../tests/gc/tests.rs"]
mod tests;
