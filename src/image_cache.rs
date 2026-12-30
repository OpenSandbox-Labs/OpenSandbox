//! 仅分发不可变制品。规则跟随模板的当前发布版本，不保存环境、凭据或用户工作盘。
use crate::{
    gateway::Call,
    model::*,
    oci, placement,
    store::{Store, audit_tx},
};
use serde_json::{Value as V, json};
use std::time::Instant;

pub async fn manage(c: &Call, uid: &str) -> Result<V> {
    let u = &c.user;
    let mut tx = c.st.db.begin().await?;
    let write = c.method != "GET";
    if write && !u.owner() {
        return Err(Fault::denied());
    }
    let lock = if write { " FOR UPDATE" } else { " FOR SHARE" };
    let obj: V = sqlx::query_scalar(&format!(
        "SELECT data FROM objects WHERE id=$1 AND team=$2 AND kind='template'{lock}"
    ))
    .bind(uid)
    .bind(&u.team)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Fault::absent)?;
    if write {
        let b = c.body()?;
        if obj["build"] != b["expectedBuild"] || obj["status"] != "ready" {
            return Err(Fault::conflict("请刷新后选择已就绪的模板版本"));
        }
        let mode = if c.method == "DELETE" {
            "off"
        } else {
            label(&b, "mode", 12)?
        };
        match mode {
            "off" => {
                sqlx::query("DELETE FROM image_cache_rules WHERE template=$1")
                    .bind(uid)
                    .execute(&mut *tx)
                    .await?;
            }
            "all" | "replicas" | "smart" | "predict" => {
                let pool = placement::check(&c.st, u, &b).await?;
                if let Some(p) = pool.as_deref() {
                    placement::pool(&mut tx, u, p).await?;
                }
                oci::lookup(&mut tx, &u.team, &obj["artifactDigest"]).await?;
                let count = int(
                    &b["replicas"],
                    if matches!(mode, "smart" | "predict") {
                        1024
                    } else {
                        1
                    },
                    1,
                    1024,
                )? as i32;
                // 相同策略重复提交保留已就绪的节点，仅重试失败项。
                sqlx::query("INSERT INTO image_cache_rules(template,mode,replicas,pool,revision) VALUES($1,$2,$3,$4,$5)
                  ON CONFLICT(template) DO UPDATE SET mode=$2,replicas=$3,pool=$4,revision=$5
                  WHERE (image_cache_rules.mode,image_cache_rules.replicas,image_cache_rules.pool) IS DISTINCT FROM ($2,$3,$4)")
                    .bind(uid).bind(mode).bind(count).bind(pool).bind(id("image")).execute(&mut *tx).await?;
                sqlx::query(
                    "DELETE FROM image_cache_entries WHERE template=$1 AND status='failed'",
                )
                .bind(uid)
                .execute(&mut *tx)
                .await?;
            }
            _ => return Err(Fault::bad("请选择有效的镜像预热策略")),
        }
        audit_tx(&mut tx, u, "template.image_cache", uid, mode, &c.rid).await?;
    }
    let mut out:V=sqlx::query_scalar("SELECT jsonb_build_object('mode',mode,'replicas',replicas,'poolID',pool) FROM image_cache_rules WHERE template=$1")
        .bind(uid).fetch_optional(&mut *tx).await?.unwrap_or(json!({"mode":"off"}));
    let nodes:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('node',t.node,'status',CASE
        WHEN NOT t.online THEN 'offline' WHEN NOT t.wanted THEN 'evicting'
        WHEN e.touched IS NULL OR e.touched < $2 THEN 'pending' ELSE e.status END,
        'durationMs',e.duration_ms,'hit',e.hit,'error',e.error,'wanted',t.wanted)
        FROM image_targets t LEFT JOIN image_cache_entries e ON e.template=t.template AND e.node=t.node
        AND e.build=t.build AND e.revision=t.revision AND e.instance=t.instance
        WHERE t.template=$1 AND (t.wanted OR NOT t.online OR e.node IS NOT NULL) ORDER BY t.node")
        .bind(uid).bind(now()-120.).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    out["build"] = obj["build"].clone();
    out["digest"] = obj["artifactDigest"].clone();
    // 显示配置目标；当可用节点不足时不能显示成已全部就绪。
    out["desired"] = if out["mode"] == "replicas" {
        out["replicas"].clone()
    } else {
        json!(nodes.iter().filter(|n| n["wanted"] == true).count())
    };
    out["ready"] = json!(nodes.iter().filter(|n| n["status"] == "ready").count());
    out["nodes"] = json!(nodes);
    Ok(out)
}

// Worker 只准备分给自己的签名视图。下载期间不持模板锁，完成后按规则版本、任期与模板构建号复核。
pub async fn reconcile(st: &Store) -> Result<()> {
    sqlx::query(
        "DELETE FROM image_cache_entries e WHERE node=$1 AND NOT EXISTS(
        SELECT 1 FROM image_targets t WHERE t.template=e.template AND t.node=e.node AND t.wanted
        AND t.revision=e.revision AND t.build=e.build AND t.instance=e.instance)",
    )
    .bind(&st.node)
    .execute(&st.db)
    .await?;
    let jobs:Vec<(String,String,String,String,String,Option<String>)>=sqlx::query_as(
        "SELECT t.template,t.team,t.build,t.revision,t.base,t.digest FROM image_targets t
        LEFT JOIN image_cache_entries e USING(template,node) WHERE t.node=$1 AND t.instance=$2 AND t.wanted
        AND (e.touched IS NULL OR e.touched<$3-CASE e.status WHEN 'ready' THEN 60 ELSE 10 END)
        ORDER BY e.touched NULLS FIRST,t.template LIMIT 8")
        .bind(&st.node).bind(&st.instance).bind(now()).fetch_all(&st.db).await?;
    for (uid, team, build, revision, base, digest) in jobs {
        // 后台预热是最低优先级，保留已有规则，待当前前台请求完成后再取。
        if crate::distribution::defer_replication() {
            break;
        }
        let start = Instant::now();
        // 命中只描述预热前的挂载状态。即便已挂载，也要重验清单，不能把节点心跳当成验签结果。
        let scope = crate::distribution::scope(&team);
        let mounted = |domain| crate::distribution::is_mounted(domain, &base).unwrap_or(false);
        let (private, public) = (mounted(&scope), mounted("public"));
        let prepared = crate::builds::image::prefetch(team.clone(), base.clone()).await;
        // 私有清单优先。首次挂载的私有视图即使与公共镜像同摘要，也不能计作热命中。
        let hit = if mounted(&scope) { private } else { public };
        let result = if !prepared {
            Err("基础镜像签名视图缺失或校验失败")
        } else if let Some(d) = &digest {
            oci::ensure_local(st, &team, d)
                .await
                .map(|app_hit| hit && app_hit)
                .map_err(|_| "应用制品未授权、签名视图缺失或校验失败")
        } else {
            Ok(hit)
        };
        sqlx::query("INSERT INTO image_cache_entries(template,node,team,build,digest,revision,instance,status,duration_ms,hit,error,touched)
            SELECT template,node,team,build,digest,revision,instance,$6,$7,$8,$9,$10 FROM image_targets
            WHERE template=$1 AND node=$2 AND instance=$3 AND build=$4 AND revision=$5 AND wanted
            ON CONFLICT(template,node) DO UPDATE SET build=excluded.build,digest=excluded.digest,revision=excluded.revision,
            instance=excluded.instance,status=$6,duration_ms=$7,hit=$8,error=$9,touched=$10")
            .bind(&uid).bind(&st.node).bind(&st.instance).bind(build).bind(revision)
            .bind(if result.is_ok(){"ready"}else{"failed"}).bind(crate::lifecycle::elapsed(start))
            .bind(result.unwrap_or(false)).bind(result.err()).bind(now()).execute(&st.db).await?;
    }
    // 规则只管理预热意图，视图和共享文件的回收统一交给分发缓存。
    Ok(())
}
