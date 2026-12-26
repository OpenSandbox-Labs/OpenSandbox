//! 全局策略与工作区覆盖项共用 settings，控制面和 Worker 每次按当前配置判定。
use super::registry;
use crate::{
    gateway::Call,
    model::{Fault, Result},
    store::{Store, audit_tx},
};
use serde_json::{Value as V, json};

const GLOBAL: &str = "import-policy";

pub async fn effective(st: &Store, team: &str) -> Result<V> {
    let defaults = json!({
        "enabled": true, "registries": registry::registries(),
        "uploadGiB": 10, "expandedGiB": 30, "concurrency": 2, "daily": 10, "minFreeGiB": 5
    });
    // 单条查询读取同一快照，工作区未设置的字段始终跟随全局策略。
    Ok(sqlx::query_scalar(
        "SELECT $1::jsonb || COALESCE((SELECT data FROM settings WHERE name=$2),'{}'::jsonb)
         || COALESCE((SELECT data FROM settings WHERE name=$3),'{}'::jsonb)",
    )
    .bind(defaults)
    .bind(GLOBAL)
    .bind(format!("{GLOBAL}:{team}"))
    .fetch_one(&st.db)
    .await?)
}

fn validate(body: &V) -> Result<()> {
    let fields = body
        .as_object()
        .ok_or_else(|| Fault::bad("导入策略须为对象"))?;
    for (key, v) in fields {
        let valid = match key.as_str() {
            "enabled" => v.is_boolean(),
            "registries" => v.as_array().is_some_and(|hosts| {
                !hosts.is_empty()
                    && hosts.len() <= 256
                    && hosts
                        .iter()
                        .all(|host| host.as_str().is_some_and(registry::valid_host))
            }),
            // Worker 按字节计算解压双份空间和保留量，限制整数范围以免换算溢出。
            "uploadGiB" => v.as_u64().is_some_and(|n| (1..=150).contains(&n)),
            "expandedGiB" | "concurrency" | "daily" => v
                .as_u64()
                .is_some_and(|n| (1..=i32::MAX as u64).contains(&n)),
            "minFreeGiB" => v.as_u64().is_some_and(|n| n <= i32::MAX as u64),
            _ => false,
        };
        if !valid {
            return Err(Fault::bad(format!("导入策略字段无效：{key}")));
        }
    }
    Ok(())
}

pub async fn manage(c: &Call, body: &V) -> Result<V> {
    let method = c.method.as_str();
    if method != "GET" {
        c.user.operator()?;
    }
    let team = c.q("team");
    let name = if c.query.contains_key("team") {
        // 显式传入空或不存在的工作区时，绝不能回退为全局写入。
        sqlx::query("SELECT id FROM teams WHERE id=$1")
            .bind(team)
            .fetch_one(&c.st.db)
            .await?;
        format!("{GLOBAL}:{team}")
    } else {
        GLOBAL.to_owned()
    };
    if method == "GET" {
        return effective(&c.st, team).await;
    }
    let mut tx = c.st.db.begin().await?;
    let action = if method == "PUT" {
        validate(body)?;
        sqlx::query(
            "INSERT INTO settings(name,data) VALUES($1,$2)
             ON CONFLICT(name) DO UPDATE SET data=EXCLUDED.data",
        )
        .bind(&name)
        .bind(body)
        .execute(&mut *tx)
        .await?;
        "import-policy.set"
    } else {
        sqlx::query("DELETE FROM settings WHERE name=$1")
            .bind(&name)
            .execute(&mut *tx)
            .await?;
        "import-policy.reset"
    };
    audit_tx(&mut tx, &c.user, action, &name, "", &c.rid).await?;
    tx.commit().await?;
    effective(&c.st, team).await
}
