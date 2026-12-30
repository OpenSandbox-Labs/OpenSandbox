//! 版本只保存通过隔离试跑的配置。别名和当前指针属于模板，不能在历史版本里再递归保存。
pub mod image;
pub mod imports;
pub mod online;
pub mod policy;
pub mod registry;
pub mod seed;
use crate::{
    gateway::Call,
    model::*,
    store::{Store, Tx, audit_tx},
};
use serde_json::{Value as V, json};

// 当前六个入口使用 deploy/rootfs.sh 生成的同一只读镜像，区别在于启动和探针配置。
pub fn runtime(t: &mut V) {
    t["architecture"] = json!(std::env::consts::ARCH);
    t["runtime"] = json!("gVisor · systrap");
    t["languages"] = json!(["Bash", "Python 3.12", "Node.js 22"]);
    t["readOnlyRoot"] = json!(true);
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Hooks {
    pub init: String,
    pub periodic: String,
    pub interval: u64,
}
impl Hooks {
    pub fn parse(v: &V) -> Result<Self> {
        Ok(Self {
            init: v["initCommand"].as_str().unwrap_or_default().into(),
            periodic: v["periodicCommand"].as_str().unwrap_or_default().into(),
            interval: int(&v["intervalSeconds"], 60, 1, 86400)? as u64,
        })
    }
}

pub fn due(s: &Session) -> bool {
    s.state == "running" && !s.light_sleep && s.next_periodic > 0. && s.next_periodic <= now()
}

// 调用者持有会话锁。只在客户实例内运行，不暴露控制路由，也不把周期任务计入用户活跃时间。
pub async fn periodic(w: &crate::worker::Worker, s: &mut Session) -> Result<()> {
    let sid = s.id.clone();
    let task = json!({"op":"command","argv":["/bin/bash","-c",s.cfg.hooks.periodic],
        "cwd":"/home/user","env":crate::catalog::open_env(&w.st,&s.cfg)?,"seconds":5});
    let rid = id("timer");
    // 先撤销本次调度，节点异常退出时不重放结果未知的命令。
    s.next_periodic = 0.;
    w.st.save(s, "running", "periodic_begin", &rid, 0).await?;
    let begin = std::time::Instant::now();
    let reply = w.io(move |e| e.rpc(&sid, &task)).await;
    let success = reply.as_ref().is_ok_and(|r| r["exitCode"] == 0);
    s.periodic_errors = if success { 0 } else { s.periodic_errors + 1 };
    // 从本次完成时刻起算下次，连续三次失败或结果未知就停止调度。
    if s.periodic_errors < 3 && reply.is_ok() {
        s.next_periodic = now() + s.cfg.hooks.interval as f64;
    }
    let action = if reply.is_err() {
        "periodic_unknown"
    } else if success {
        "periodic"
    } else {
        "periodic_failed"
    };
    w.st.save(s, "running", action, &rid, crate::lifecycle::elapsed(begin))
        .await
}

pub fn active(row: &V) -> &V {
    if row["status"] == "building" && row["_fallback"]["status"] == "ready" {
        &row["_fallback"]
    } else {
        row
    }
}

pub async fn archive(tx: &mut Tx<'_>, t: &V) -> Result<()> {
    if t["status"] == "ready" {
        sqlx::query(
            "INSERT INTO template_versions(template,build,data,created)
            VALUES($1,$2,$3::jsonb-ARRAY['history','aliases','prewarm','_recipe','canary','_fallback','lastError'], $4)
            ON CONFLICT DO NOTHING",
        )
        .bind(t["id"].as_str())
        .bind(t["build"].as_str())
        .bind(t)
        .bind(t["updatedAt"].as_f64().unwrap_or_else(now))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

// 仅从已按 Team 验证的模板取版本。ID 全局唯一，删除模板时数据库级联删除历史密文。
async fn version(tx: &mut Tx<'_>, current: &V, build: &str) -> Result<V> {
    if current["build"] == build {
        return Ok(current.clone());
    }
    Ok(
        sqlx::query_scalar("SELECT data FROM template_versions WHERE template=$1 AND build=$2")
            .bind(current["id"].as_str())
            .bind(build)
            .fetch_one(&mut **tx)
            .await?,
    )
}

pub async fn select(st: &Store, row: V, requested: &V) -> Result<V> {
    let current = active(&row);
    if current["status"] != "ready" {
        return Err(Fault::conflict("模板或快照未就绪"));
    }
    // 只分配未指定版本的新建流量，显式 latest、别名和预热规则始终固定。
    let requested = if requested.is_null()
        && current["canary"]["percent"]
            .as_u64()
            .is_some_and(|p| rand::random::<u32>() % 100 < p as u32)
    {
        &current["canary"]["build"]
    } else {
        requested
    };
    if requested.is_null() || requested == "latest" {
        return Ok(current.clone());
    }
    if current["kind"] != "template" {
        return Err(Fault::bad("只有工作区模板支持选择构建版本"));
    }
    let tag = requested
        .as_str()
        .filter(|v| safe_id(v))
        .ok_or_else(|| Fault::bad("模板版本或别名无效"))?;
    let build = current["aliases"][tag].as_str().unwrap_or(tag);
    let mut tx = st.db.begin().await?;
    let mut selected = version(&mut tx, current, build).await?;
    tx.commit().await?;
    selected["name"] = current["name"].clone();
    Ok(selected)
}

fn protected(t: &V) -> bool {
    t["_env"].as_object().is_some_and(|vars| !vars.is_empty())
}

pub fn describe(mut row: V, u: &User) -> V {
    if protected(&row) && !u.secret_access() {
        // 历史版本可能包含当前版本已移除的密文，普通协作者不能查看脚本或回滚到该版本。
        return json!({"id":row["id"],"name":row["name"],"build":row["build"],"updatedAt":row["updatedAt"],
            "status":row["status"],"protected":true});
    }
    row["visibility"] = json!(if row["_recipe"].is_object() {
        "community"
    } else {
        "private"
    });
    row["envNames"] = json!(
        row["_env"]
            .as_object()
            .map(|o| o.keys().collect::<Vec<_>>())
            .unwrap_or_default()
    );
    row["imageDigest"] = row["_image"].clone();
    public(row)
}

pub async fn versions(c: &Call, uid: &str) -> Result<V> {
    let row = c.st.item(&c.user.team, "template", uid).await?;
    let t = active(&row);
    let mut rows: Vec<V> = sqlx::query_scalar(
        "SELECT data FROM template_versions WHERE template=$1 ORDER BY created DESC,build",
    )
    .bind(t["id"].as_str())
    .fetch_all(&c.st.db)
    .await?;
    // 旧部署中仅当前模板有完整配置，构建日志不能伪装成可回退的版本。
    if t["status"] == "ready" && !rows.iter().any(|v| v["build"] == t["build"]) {
        rows.insert(0, t.clone());
    }
    let items = rows
        .into_iter()
        .map(|r| describe(r, &c.user))
        .collect::<Vec<_>>();
    Ok(
        json!({"current":t["build"],"canary":t["canary"],"published":t["_recipe"].is_object(),"aliases":t.get("aliases").cloned().unwrap_or(json!({})),"versions":items}),
    )
}

// 切换引用时锁住版本中原来的卷，不能让删除与回滚交错后留下悬空引用。
pub async fn lock_volumes(tx: &mut Tx<'_>, team: &str, mounts: &V) -> Result<()> {
    for m in mounts.as_array().into_iter().flatten() {
        let row:V=sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND kind='volume' AND id=$2 AND data->>'status'='ready' FOR SHARE SKIP LOCKED")
            .bind(team).bind(m["name"].as_str()).fetch_optional(&mut **tx).await?
            .ok_or_else(|| Fault::conflict("模板绑定的原始存储卷已不可用"))?;
        crate::catalog::check_mount_access(&row)?;
        if row["readOnly"] == true && m["readOnly"] != true {
            return Err(Fault::conflict("模板的卷写权限已失效"));
        }
    }
    Ok(())
}

pub async fn point(c: &Call, uid: &str, alias: bool, remove: Option<&str>) -> Result<V> {
    let b = c.body()?;
    let mut tx = c.st.db.begin().await?;
    let mut current: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE team=$1 AND kind='template' AND id=$2 FOR UPDATE",
    )
    .bind(&c.user.team)
    .bind(uid)
    .fetch_one(&mut *tx)
    .await?;
    if current["status"] != "ready" {
        return Err(Fault::conflict("模板未就绪或正在构建"));
    }
    if let Some(expected) = b.get("expectedBuild")
        && expected != &current["build"]
    {
        return Err(Fault::conflict("模板已更新，请刷新后重试"));
    }
    let build = if remove.is_some() {
        ""
    } else {
        label(&b, "build", 80)?
    };
    let target = if remove.is_some() {
        V::Null
    } else {
        version(&mut tx, &current, build).await?
    };
    if !c.user.secret_access() && (protected(&current) || protected(&target)) {
        return Err(Fault::denied());
    }
    if !alias && current["build"] == build {
        return Ok(describe(current, &c.user));
    }
    crate::oci::lookup(&mut tx, &c.user.team, &target["artifactDigest"]).await?;
    lock_volumes(&mut tx, &c.user.team, &target["volumeMounts"]).await?;
    let mut aliases = current.get("aliases").cloned().unwrap_or(json!({}));
    let (action, detail) = if alias {
        let tag = name(match remove {
            Some(key) => key,
            None => label(&b, "alias", 48)?,
        })?;
        if tag == "latest" || tag.starts_with("rev-") {
            return Err(Fault::bad("latest 与 rev- 前缀由系统保留"));
        }
        let items = aliases.as_object_mut().unwrap();
        if let Some(previous) = items.get(tag).and_then(V::as_str)
            && !c.user.secret_access()
            && protected(&version(&mut tx, &current, previous).await?)
        {
            return Err(Fault::denied());
        }
        if remove.is_some() {
            items.remove(tag).ok_or_else(Fault::absent)?;
        } else {
            if items.len() >= 16 && !items.contains_key(tag) {
                return Err(Fault::bad("每个模板最多保留 16 个别名"));
            }
            items.insert(tag.into(), json!(build));
        }
        ("template.alias", format!("{tag} {build}"))
    } else {
        // 版本回退只移动新建指针。旧实例保留自己的配置，历史卷必须仍然是原来的卷。
        archive(&mut tx, &current).await?;
        let mut next = target;
        for k in ["name", "history", "createdAt"] {
            next[k] = current[k].clone();
        }
        next.as_object_mut().unwrap().remove("prewarm");
        next["lastError"] = json!("");
        current = next;
        ("template.rollback", build.to_owned())
    };
    current["aliases"] = aliases;
    let ts = now();
    current["updatedAt"] = json!(ts);
    sqlx::query("UPDATE objects SET data=$1,updated=$2 WHERE team=$3 AND id=$4")
        .bind(&current)
        .bind(ts)
        .bind(&c.user.team)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    audit_tx(&mut tx, &c.user, action, uid, &detail, &c.rid).await?;
    tx.commit().await?;
    if !alias {
        crate::prewarm::reclaim(&c.st, Some(uid), None).await?;
    }
    Ok(describe(current, &c.user))
}

// 社区只发布可审阅的构建配方，绝不转发租户对象、镜像授权和历史记录。
pub async fn community(c: &Call) -> Result<V> {
    let rows: Vec<V> = sqlx::query_scalar("SELECT o.data->'_recipe' FROM objects o JOIN teams t ON o.team=t.id JOIN accounts a ON o.account=a.id WHERE t.enabled AND a.enabled AND NOT a.blocked AND o.kind='template' AND o.data->'_recipe' IS NOT NULL AND o.data->>'status'='ready' ORDER BY o.updated DESC LIMIT 200")
        .fetch_all(&c.st.db).await?;
    Ok(V::Array(rows))
}

pub async fn rollout(c: &Call, uid: &str, publish: bool) -> Result<V> {
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    let b = c.body()?;
    let mut tx = c.st.db.begin().await?;
    let mut row: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE team=$1 AND kind='template' AND id=$2 FOR UPDATE",
    )
    .bind(&c.user.team)
    .bind(uid)
    .fetch_one(&mut *tx)
    .await?;
    if row["status"] != "ready" || row["build"] != b["expectedBuild"] {
        return Err(Fault::conflict("请刷新后确认当前版本"));
    }
    let remove = c.method == "DELETE";
    let action = if publish {
        if remove {
            row.as_object_mut().unwrap().remove("_recipe");
        } else {
            if protected(&row)
                || row["volumeMounts"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                || !row["artifactDigest"].is_null()
            {
                return Err(Fault::bad("含环境变量、存储卷或私有应用制品的模板不能发布"));
            }
            let mut recipe = json!({"id":row["build"],"title":row["name"],"group":"community","visibility":"community"});
            for key in [
                "base",
                "cpuCount",
                "memoryMB",
                "diskSizeMB",
                "initCommand",
                "startCommand",
                "readyCommand",
                "periodicCommand",
                "intervalSeconds",
            ] {
                recipe[key] = row[key].clone();
            }
            recipe["description"] = json!(row["description"].as_str().unwrap_or_default());
            recipe["network"] = crate::catalog::network(&row["network"])?;
            row["_recipe"] = recipe;
        }
        if remove {
            "template.unpublish"
        } else {
            "template.publish"
        }
    } else {
        if remove {
            row.as_object_mut().unwrap().remove("canary");
        } else {
            let build = label(&b, "build", 80)?;
            let percent = int(&b["percent"], 0, 1, 100)?;
            if row["build"] == build {
                return Err(Fault::bad("请选择其他版本"));
            }
            let target = version(&mut tx, &row, build).await?;
            if protected(&target) || protected(&row) {
                return Err(Fault::bad("含环境变量的版本不能参与灰度"));
            }
            lock_volumes(&mut tx, &c.user.team, &target["volumeMounts"]).await?;
            crate::oci::lookup(&mut tx, &c.user.team, &target["artifactDigest"]).await?;
            row["canary"] = json!({"build":build,"percent":percent});
        }
        if remove {
            "template.canary.stop"
        } else {
            "template.canary"
        }
    };
    sqlx::query("UPDATE objects SET data=$1,updated=$2 WHERE team=$3 AND id=$4")
        .bind(&row)
        .bind(now())
        .bind(&c.user.team)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    let detail = json!({"current":row["build"],"canary":row["canary"]}).to_string();
    audit_tx(&mut tx, &c.user, action, uid, &detail, &c.rid).await?;
    tx.commit().await?;
    Ok(describe(row, &c.user))
}
