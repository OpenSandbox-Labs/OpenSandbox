use super::*;
use crate::{
    e2b::{frame, unframe},
    worker::Job,
};
use std::{collections::BTreeMap, convert::Infallible, time::Duration};
use tokio_stream::wrappers::ReceiverStream;

fn snapshot(c: &Call, path: &str, recursive: bool) -> Job {
    // 监听只走 observe，暂停、超时和断开均终止本轮，不续租也不自动唤醒。
    c.job(
        &c.sid,
        "observe",
        json!({"op":"WatchSnapshot","path":path,"depth":if recursive{8}else{1}}),
    )
}

fn entries(snapshot: &V) -> Result<BTreeMap<&str, &V>> {
    let base = snapshot["path"].as_str().ok_or_else(Fault::busy)?;
    let mut out = BTreeMap::new();
    for entry in snapshot["entries"].as_array().ok_or_else(Fault::busy)? {
        let name = entry["path"]
            .as_str()
            .and_then(|p| p.strip_prefix(base))
            .and_then(|p| p.strip_prefix('/'))
            .ok_or_else(Fault::busy)?;
        out.insert(name, entry);
    }
    Ok(out)
}

fn delta(previous: &V, current: &V, include: bool) -> Result<Vec<V>> {
    let old = entries(previous)?;
    let new = entries(current)?;
    let mut events = vec![];
    for (name, v) in &old {
        if !new.contains_key(name) {
            let moved = new
                .iter()
                .any(|(n, e)| !old.contains_key(n) && e["identity"] == v["identity"]);
            events.push(json!({"name":name,"type":if moved{4}else{3}}));
        }
    }
    for (name, v) in new {
        let kind = match old.get(name) {
            None => 1,
            Some(prev) if prev["mode"] != v["mode"] => 5,
            Some(prev) if v["type"] != 2 && prev["version"] != v["version"] => 2,
            _ => continue,
        };
        let mut event = json!({"name":name,"type":kind});
        if include {
            let mut entry = v.clone();
            if let Some(map) = entry.as_object_mut() {
                map.remove("identity");
                map.remove("version");
            }
            event["entry"] = entry;
        }
        events.push(event);
    }
    Ok(events)
}

pub async fn stream(c: &Call) -> Result<Response> {
    let b = unframe(&c.raw)?;
    let path = b["path"]
        .as_str()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| Fault::bad("需要监听目录"))?;
    let task = snapshot(c, path, b["recursive"] == true);
    let include = b["includeEntry"] == true;
    let mut previous = task.route(&c.st).await?;
    entries(&previous)?;
    let st = c.st.clone();
    let limit = match header(&c.headers, "connect-timeout-ms") {
        "" | "0" => None,
        ms => Some(
            c.arrived + ms.parse::<u64>().map_err(|_| Fault::bad("监听期限无效"))? as f64 / 1000.,
        ),
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        if tx.send(Ok(frame(json!({"start":{}}), 0))).await.is_err() {
            return;
        }
        let mut heartbeat = now();
        let end = loop {
            tokio::select! {
                _=tx.closed()=>return,
                _=tokio::time::sleep(Duration::from_millis(280))=>{}
            }
            if limit.is_some_and(|t| t <= now()) {
                break json!({"error":{"code":"deadline_exceeded","message":"目录监听期限已到"}});
            }
            let Ok(current) = task.route(&st).await else {
                break json!({"error":{"code":"unavailable","message":"监听中断，请重新列举目录或使用游标读取变化"}});
            };
            if current["generation"] != previous["generation"] {
                break json!({"error":{"code":"unavailable","message":"实例运行代次已变化，请重新列举目录"}});
            }
            let Ok(events) = delta(&previous, &current, include) else {
                break json!({"error":{"code":"data_loss","message":"目录快照异常，请重新列举目录"}});
            };
            previous = current;
            for event in events {
                if tx
                    .send(Ok(frame(json!({"filesystem":event}), 0)))
                    .await
                    .is_err()
                {
                    return;
                }
                heartbeat = now();
            }
            if now() - heartbeat >= 10. {
                if tx
                    .send(Ok(frame(json!({"keepalive":{}}), 0)))
                    .await
                    .is_err()
                {
                    return;
                }
                heartbeat = now();
            }
        };
        let _ = tx.send(Ok(frame(end, 2))).await;
    });
    Ok(bytes(
        "application/connect+json",
        Body::from_stream(ReceiverStream::new(rx)),
    ))
}

pub async fn changes(c: &Call) -> Result<Response> {
    let path = c.q("path");
    let recursive = c.q("recursive") == "true";
    if path.is_empty() {
        return Err(Fault::bad("需要监听目录"));
    }
    let current = snapshot(c, path, recursive).route(&c.st).await?;
    let cursor = c.q("cursor");
    // 客户端可跨 API 副本续取。每实例仅保留最近八份基线，窗口失效明确报告 gap。
    let key = c.st.key(&format!("changes:{}:{}", c.user.team, c.sid));
    let scope = digest(format!("{path}:{recursive}:{}", current["generation"]));
    let mut redis = c.st.redis.clone();
    let mut previous = None;
    if !cursor.is_empty() {
        let history: Vec<String> = redis::cmd("LRANGE")
            .arg(&key)
            .arg(0)
            .arg(7)
            .query_async(&mut redis)
            .await?;
        for item in history {
            if equal(cursor, &digest(&item)) {
                let mut row: V = serde_json::from_str(&item)?;
                if row["scope"] == scope {
                    previous = Some(row["snapshot"].take())
                }
                break;
            }
        }
    }
    let events = if let Some(old) = previous.as_ref() {
        delta(old, &current, true)?
    } else {
        vec![]
    };
    let entry = json!({"scope":scope,"snapshot":current}).to_string();
    let next = digest(&entry);
    let mut history = redis::pipe();
    // 仅在写入游标时持有实例共享锁。删除意图一经提交，迟到的观察请求不能重新留下目录名。
    let mut tx = c.st.db.begin().await?;
    crate::governance::lock_running(&mut tx, c).await?;
    history.atomic();
    if next != cursor || previous.is_none() {
        history
            .cmd("LPUSH")
            .arg(&key)
            .arg(&entry)
            .ignore()
            .cmd("LTRIM")
            .arg(&key)
            .arg(0)
            .arg(7)
            .ignore();
    }
    history
        .cmd("EXPIRE")
        .arg(&key)
        .arg(120)
        .ignore()
        .query_async::<()>(&mut redis)
        .await?;
    tx.commit().await?;
    Ok(ok(
        json!({"cursor":next,"gap":!cursor.is_empty() && previous.is_none(),"events":events,"coalesced":true}),
    ))
}
