//! POP 风格的工作区管理接口。鉴权、计量和审计均由 OpenSandbox 完成。
use crate::{gateway::Call, identity, model::*, quota, resources, store::audit_tx};
use serde_json::{Value as V, json};

fn fields(b: &V, allowed: &[&str]) -> Result<()> {
    if b.as_object()
        .unwrap()
        .keys()
        .any(|k| !allowed.contains(&k.as_str()))
    {
        return Err(Fault::bad("OpenSandbox 不支持该参数"));
    }
    Ok(())
}

fn number(c: &Call, key: &str, default: usize, min: usize, max: usize) -> Result<usize> {
    match c.query.get(key) {
        None => Ok(default),
        Some(s) => s
            .parse()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| Fault::bad("分页参数无效")),
    }
}

fn page(c: &Call, key: &str, rows: Vec<V>) -> Result<V> {
    let n = number(c, "pageNumber", 1, 1, 1_000_000)?;
    let size = number(c, "pageSize", 20, 1, 100)?;
    let mut out = json!({"pageNumber":n,"pageSize":size,"total":rows.len()});
    out[key] = V::Array(rows.into_iter().skip((n - 1) * size).take(size).collect());
    Ok(out)
}

fn timestamp(v: &V) -> Option<String> {
    chrono::DateTime::from_timestamp_millis((v.as_f64()? * 1000.) as i64).map(|t| t.to_rfc3339())
}

fn team(t: &V) -> V {
    json!({"teamID":t["id"],"teamName":t["name"],"plan":t["plan"],
        "createdTime":timestamp(&t["created"]),"status":"active","allowUpdateTeamName":true,"readOnly":false})
}

async fn teams(c: &Call, path: &[&str]) -> Result<V> {
    let u = &c.user;
    match (c.method.as_str(), path) {
        ("GET", []) => {
            let rows: Vec<V> = sqlx::query_scalar(
                "SELECT to_jsonb(t) FROM teams t WHERE account=$1 AND enabled ORDER BY created,id",
            )
            .bind(&u.account)
            .fetch_all(&c.st.db)
            .await?;
            page(
                c,
                "teams",
                rows.iter()
                    .filter(|t| {
                        t["name"]
                            .as_str()
                            .unwrap_or_default()
                            .contains(c.q("teamName"))
                            && (c.q("plan").is_empty() || t["plan"] == c.q("plan"))
                    })
                    .map(team)
                    .collect(),
            )
        }
        ("GET", [id]) => {
            let t: V = sqlx::query_scalar(
                "SELECT to_jsonb(t) FROM teams t WHERE account=$1 AND id=$2 AND enabled",
            )
            .bind(&u.account)
            .bind(id)
            .fetch_one(&c.st.db)
            .await?;
            Ok(json!({"team":team(&t)}))
        }
        ("POST", []) | ("PUT", [_]) => {
            let b = c.body()?;
            fields(&b, &["teamName", "plan"])?;
            let name = label(&b, "teamName", 48)?;
            let plan = match b.get("plan") {
                Some(v) if v == "balanced" || v == "performance" => v.as_str(),
                Some(_) => return Err(Fault::bad("OpenSandbox 支持 balanced 或 performance")),
                None => None,
            };
            let t = if let [id] = path {
                // 仅改名时保留原计划，避免并发覆盖其他修改。
                let mut tx = c.st.db.begin().await?;
                let row: V = sqlx::query_scalar("UPDATE teams AS t SET name=$3,plan=coalesce($4,plan) WHERE account=$1 AND id=$2 AND enabled RETURNING to_jsonb(t)")
                    .bind(&u.account).bind(id).bind(name).bind(plan).fetch_one(&mut *tx).await?;
                audit_tx(&mut tx, u, "team.update", id, name, &c.rid).await?;
                tx.commit().await?;
                row
            } else {
                identity::team(&c.st, u, &json!({"name":name,"plan":plan}), None, &c.rid).await?
            };
            Ok(json!({"team":team(&t)}))
        }
        ("DELETE", [id]) => {
            // 禁止删除当前或首个工作区。只删除空团队，保留仍被历史记录引用的工作区。
            let mut tx = c.st.db.begin().await?;
            quota::account_lock(&mut tx, &u.account, false).await?;
            // 先锁住父行，避免检查空团队时并发插入的 OCI 产物被级联删除。
            sqlx::query("SELECT id FROM teams WHERE account=$1 AND id=$2 FOR UPDATE")
                .bind(&u.account)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
            let deleted = sqlx::query(
                "DELETE FROM teams WHERE account=$1 AND id=$2 AND id<>$3
                AND id<>(SELECT id FROM teams WHERE account=$1 ORDER BY created,id LIMIT 1)
                AND NOT EXISTS (SELECT 1 FROM oci_artifacts WHERE team=$2)",
            )
            .bind(&u.account)
            .bind(id)
            .bind(&u.team)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                if e.as_database_error()
                    .is_some_and(|d| d.is_foreign_key_violation())
                {
                    Fault::conflict("工作区仍有资源、成员或历史记录")
                } else {
                    e.into()
                }
            })?;
            if deleted.rows_affected() == 0 {
                return Err(Fault::absent());
            }
            audit_tx(&mut tx, u, "team.delete", id, "", &c.rid).await?;
            tx.commit().await?;
            Ok(json!({}))
        }
        _ => Err(Fault::absent()),
    }
}

fn key(k: &V) -> V {
    // 只映射公开字段。完整密钥仅由创建或轮换事务返回。
    let mut out = json!({"apiKeyID":k["id"],"apiKeyName":k["description"],"apiKeyMask":k["masked"],
        "teamID":k["team"],"createdTime":timestamp(&k["createdAt"]),"expireTime":timestamp(&k["expiresAt"]),
        "status":if k["enabled"]==true {"active"} else {"inactive"}});
    if let Some(secret) = k.get("secret") {
        out["apiKeyValue"] = secret.clone();
    }
    for (field, mode) in [("ipWhitelist", "allow"), ("ipBlacklist", "deny")] {
        if k["mode"] == mode {
            out[field] = V::Array(
                k["cidrs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|ip| json!({"ipAddress":ip}))
                    .collect(),
            );
        }
    }
    out
}

fn key_body(c: &Call, create: bool) -> Result<V> {
    let b = c.body()?;
    fields(
        &b,
        &[
            "apiKeyName",
            "teamID",
            "status",
            "expireTime",
            "ipWhitelist",
            "ipBlacklist",
        ],
    )?;
    if b.get("teamID").is_some_and(|id| id != &c.user.team) {
        return Err(Fault::denied());
    }
    let mut patch = json!({});
    if create || b.get("apiKeyName").is_some() {
        patch["description"] = json!(label(&b, "apiKeyName", 120)?);
    }
    if let Some(v) = b.get("status") {
        if v != "active" && v != "inactive" {
            return Err(Fault::bad("密钥状态无效"));
        }
        patch["enabled"] = json!(v == "active");
    }
    if let Some(v) = b.get("expireTime") {
        patch["expiresAt"] = if v == "" {
            V::Null
        } else {
            let t = chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap_or_default())
                .map_err(|_| Fault::bad("请使用 RFC 3339 过期时间"))?;
            json!(t.timestamp_millis() as f64 / 1000.)
        };
    }
    // OpenSandbox 每个密钥只能有一种来源策略；不能静默丢掉另一组限制。
    for (field, mode) in [("ipWhitelist", "allow"), ("ipBlacklist", "deny")] {
        if let Some(v) = b.get(field) {
            let list = v
                .as_array()
                .filter(|l| !l.is_empty() && patch.get("mode").is_none())
                .ok_or_else(|| Fault::bad("请选择一组非空 IP 来源规则"))?;
            patch["mode"] = json!(mode);
            patch["cidrs"] = V::Array(list.iter().map(|r| r["ipAddress"].clone()).collect());
        }
    }
    Ok(patch)
}

async fn keys(c: &Call, path: &[&str]) -> Result<V> {
    if !c.q("teamID").is_empty() && c.q("teamID") != c.user.team {
        return Err(Fault::denied());
    }
    let k = match (c.method.as_str(), path) {
        ("GET", []) => {
            let rows = c.st.items(&c.user.team, "key").await?;
            return page(
                c,
                "apiKeys",
                rows.iter()
                    .map(key)
                    .filter(|k| {
                        k["apiKeyName"]
                            .as_str()
                            .unwrap_or_default()
                            .contains(c.q("apiKeyName"))
                            && (c.q("status").is_empty() || k["status"] == c.q("status"))
                    })
                    .collect(),
            );
        }
        ("GET", [id]) => c.st.item(&c.user.team, "key", id).await?,
        ("POST", []) => resources::save_key_body(c, None, false, key_body(c, true)?, false).await?,
        ("PUT", [id]) => {
            resources::save_key_body(c, Some(id), false, key_body(c, false)?, false).await?
        }
        ("PUT", [id, "reset"]) => {
            fields(&c.body()?, &[])?;
            resources::save_key_body(c, Some(id), true, json!({}), false).await?
        }
        ("DELETE", [id]) => {
            resources::delete(c, "key", id).await?;
            return Ok(json!({}));
        }
        _ => return Err(Fault::absent()),
    };
    Ok(json!({"apiKey":key(&k)}))
}

const METRICS: [(&str, &str); 4] = [
    ("cpuCores", "cpuCount"),
    ("memoryGB", "memoryMB"),
    ("instanceCount", "sessions"),
    ("scalingCpuCoresPerMinute", "coresPerMinute"),
];

fn metrics(data: &V) -> V {
    let mut out = json!({});
    for (name, local) in METRICS {
        if let Some(v) = data[local].as_f64() {
            out[name] = if local == "memoryMB" {
                json!(v / 1024.)
            } else {
                data[local].clone()
            };
        }
    }
    out
}

fn limits(row: &V) -> V {
    let mut out = metrics(&row["limits"]);
    out["tagValue"] = row["id"].clone();
    out
}

async fn quotas(c: &Call, path: &[&str]) -> Result<V> {
    let u = &c.user;
    match (c.method.as_str(), path) {
        ("GET", []) => {
            let size = number(c, "maxResults", 20, 1, 100)?;
            let start = number(c, "nextToken", 0, 0, 1_000_000)?;
            let data = quota::summary(&c.st, &u.account).await?;
            let mut rows: Vec<_> = data["teams"]
                .as_array()
                .unwrap()
                .iter()
                .map(limits)
                .collect();
            rows.sort_by_key(|q| q["tagValue"].as_str().unwrap_or_default().to_owned());
            let next = (start + size < rows.len()).then(|| (start + size).to_string());
            Ok(
                json!({"maxResults":size,"nextToken":next,"quotas":rows.into_iter().skip(start).take(size).collect::<Vec<_>>()}),
            )
        }
        ("GET", ["tag"]) => {
            let row = quota::team_summary(&c.st, u, c.q("tagValue")).await?;
            Ok(json!({"quota":limits(&row),"usage":metrics(&row["usage"])}))
        }
        ("PUT" | "DELETE", ["tag"]) => {
            let b = c.body()?;
            let delete = c.method == "DELETE";
            fields(
                &b,
                &[
                    "tagValue",
                    "cpuCores",
                    "memoryGB",
                    "instanceCount",
                    "scalingCpuCoresPerMinute",
                ],
            )?;
            let id = if delete {
                c.q("tagValue")
            } else {
                label(&b, "tagValue", 64)?
            };
            let mut patch = json!({});
            // 删除只恢复本接口对应项的账号继承，保留控制台单独配置的预留和并发。
            for (name, local) in METRICS {
                if delete {
                    patch[local] = V::Null;
                } else if let Some(v) = b.get(name) {
                    let n = v.as_f64().ok_or_else(|| Fault::bad("配额应为数字"))?;
                    patch[local] = if local == "memoryMB" {
                        json!(n * 1024.)
                    } else {
                        v.clone()
                    };
                }
            }
            let row =
                quota::set_team(&c.st, u, &u.account, id, &json!({"limits":patch}), &c.rid).await?;
            Ok(json!({"quota":limits(&row)}))
        }
        _ => Err(Fault::absent()),
    }
}

pub async fn dispatch(c: &Call, path: &[&str]) -> Result<V> {
    // 仅工作区所有者会话可管理账号资源。普通 E2B 密钥不能签发新凭据。
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    if ["resourceGroupID", "userID"]
        .iter()
        .any(|k| c.query.contains_key(*k))
    {
        return Err(Fault::bad("OpenSandbox 不支持云资源组或 RAM 用户筛选"));
    }
    let mut out = match path {
        ["teams", rest @ ..] => teams(c, rest).await?,
        ["api-keys", rest @ ..] => keys(c, rest).await?,
        ["quotas", rest @ ..] => quotas(c, rest).await?,
        _ => return Err(Fault::absent()),
    };
    out["requestId"] = json!(c.rid);
    out["code"] = json!("200");
    out["message"] = json!("success");
    Ok(out)
}
