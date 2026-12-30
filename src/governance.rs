//! 以原有 deleting 状态和 Worker 的单实例锁驱动清理。回执记录已验证的边界，不代替实际回收。
use crate::{
    disk,
    gateway::Call,
    model::*,
    observe,
    store::{Store, Tx},
    worker::Worker,
};
use redis::AsyncCommands;
use serde_json::{Value as V, json};

// 文件上传、签发链接及目录游标都可能在之前完成鉴权。发布前锁住状态，不能在注销后留下新授权或数据。
pub async fn lock_running(tx: &mut Tx<'_>, c: &Call) -> Result<()> {
    sqlx::query("SELECT 1 FROM sessions WHERE team=$1 AND id=$2 AND state='running' FOR SHARE")
        .bind(&c.user.team)
        .bind(&c.sid)
        .fetch_one(&mut **tx)
        .await?;
    Ok(())
}

async fn scope(tx: &mut Tx<'_>, s: &Session) -> Result<V> {
    // 只计数，不复制路径、文件内容、命令、用户标签或卷挂载点。独立对象按自己的生命周期维护。
    Ok(sqlx::query_scalar("SELECT jsonb_build_object(
        'volumes',$3::int, 'browser',$4::bool,
        'snapshots',(SELECT count(*) FROM objects WHERE kind='snapshot' AND team=$1 AND data->>'source'=$2),
        'deliveries',(SELECT count(*) FROM file_blobs WHERE kind='artifact' AND team=$1 AND sid=$2),
        'uploads',(SELECT count(*) FROM file_blobs WHERE kind='upload' AND team=$1 AND sid=$2),
        'ports',(SELECT count(*) FROM port_grants WHERE team=$1 AND sid=$2 AND expires>$5),
        'links',(SELECT count(*) FROM file_links WHERE team=$1 AND sid=$2 AND NOT revoked AND expires>$5),
        'debugKeys',(SELECT count(*) FROM objects WHERE team=$1 AND kind='key' AND data->'debug'='true' AND data->'policy'->>'sandboxID'=$2),
        's3',(SELECT count(*) FROM objects WHERE team=$1 AND kind='s3' AND data->>'sid'=$2))")
        .bind(&s.team).bind(&s.id).bind(s.cfg.mounts.len() as i32).bind(s.cfg.browser).bind(now())
        .fetch_one(&mut **tx).await?)
}

async fn revoke(tx: &mut Tx<'_>, s: &Session) -> Result<()> {
    sqlx::query("DELETE FROM objects WHERE team=$1 AND kind='key' AND data->'debug'='true' AND data->'policy'->>'sandboxID'=$2")
        .bind(&s.team).bind(&s.id).execute(&mut **tx).await?;
    crate::s3::release(tx, &s.id).await?;
    // 已导出的交付物独立存在，未提交的数据则必须清除。
    for sql in [
        "DELETE FROM port_grants WHERE team=$1 AND sid=$2",
        "DELETE FROM file_links WHERE team=$1 AND sid=$2",
        "DELETE FROM file_blobs WHERE team=$1 AND sid=$2 AND kind='upload'",
    ] {
        sqlx::query(sql)
            .bind(&s.team)
            .bind(&s.id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

impl Worker {
    pub(crate) async fn kill(&self, s: &mut Session, action: &str, rid: &str) -> Result<()> {
        let mut tx = self.st.db.begin().await?;
        let started = now();
        let due = match action {
            "expired" => s.expires,
            "lease_end" | "prewarm_expired" => s.deadline,
            "lifetime_end" => s.life_limit().unwrap_or(started),
            _ => started,
        };
        // 删除意图、入口撤销与工单一起提交。旧版本中途退出的 deleting 记录允许从该步骤接管。
        s.cfg.auto_wake = false;
        s.cfg.network = V::Null;
        Store::transition(&mut tx, s, "deleting", "delete_begin", rid, 0).await?;
        let audience = if s.cfg.trial || s.cfg.warm.is_some() {
            "internal".into()
        } else if s.cfg.exclusive.is_empty() {
            String::new()
        } else {
            digest(&s.cfg.exclusive)
        };
        let inventory = scope(&mut tx, s).await?;
        // 定时任务与管理员都可能接手到期清理。终态事件沿用首次回执的原因，重试请求号仍用于追踪本次操作。
        let (phase, cause): (String, String) = sqlx::query_as("INSERT INTO deletion_receipts
            (sid,id,team,audience,rid,cause,started,due_at,kept,phase)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'runtime')
            ON CONFLICT(sid) DO UPDATE SET attempts=deletion_receipts.attempts+1,retry_at=NULL,fault=NULL
            RETURNING phase,cause")
            .bind(&s.id).bind(id("erase")).bind(&s.team).bind(audience).bind(rid).bind(action)
            .bind(started).bind(due).bind(inventory).fetch_one(&mut *tx).await?;
        revoke(&mut tx, s).await?;
        tx.commit().await?;
        if let Err(err) = self.cleanup(s, &phase, &cause, rid).await {
            // 不保存来自运行时的原文。用户路径、宿主目录或密钥都不能出现在运维列表和回执里。
            tracing::warn!(sid = s.id, reason = err.reason, "session cleanup pending");
            sqlx::query("UPDATE deletion_receipts SET retry_at=$2,fault=phase WHERE sid=$1 AND completed IS NULL")
                .bind(&s.id).bind(now()+30.).execute(&self.st.db).await?;
            return Err(Fault::new(
                503,
                "cleanup_pending",
                "实例正在清理，请在数据治理中查看回执和重试时间",
            ));
        }
        Ok(())
    }

    async fn cleanup(&self, s: &mut Session, phase: &str, action: &str, rid: &str) -> Result<()> {
        let mut step = phase;
        if step == "runtime" {
            self.streams.close(&s.id, None).await;
            let sid = s.id.clone();
            self.io(move |e| e.stop(&sid)).await?;
            // 进程实际停止后结束计算计量。即使卷卸载或缓存清理暂时失败，也不能继续计费。
            let mut tx = self.st.db.begin().await?;
            Store::transition(&mut tx, s, "deleting", "delete_stopped", rid, 0).await?;
            sqlx::query("UPDATE deletion_receipts SET phase='workspace' WHERE sid=$1")
                .bind(&s.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            step = "workspace";
        }
        if step == "workspace" {
            // 停止写入之后再保留工作目录，确认卷可用之前不能删除唯一的恢复点。
            if s.cfg.keep_workspace {
                self.retain_workspace(s).await?;
            }
            self.collect_checkpoint(s).await?;
            let sid = s.id.clone();
            let prefix = crate::checkpoint::remote::prefix(s);
            let points = s.points.clone();
            self.io(move |e| {
                for p in points {
                    crate::checkpoint::remote::remove(&format!(
                        "checkpoints/{sid}/{}",
                        p.generation
                    ))?;
                }
                crate::checkpoint::remote::remove(&prefix)?;
                e.detach(&sid)?;
                disk::remove(&e.bundle(&sid))?;
                if e.bundle(&sid).try_exists()? {
                    return Err(Fault::worker("实例目录仍存在"));
                }
                Ok(())
            })
            .await?;
            sqlx::query("UPDATE deletion_receipts SET phase='cache' WHERE sid=$1")
                .bind(&s.id)
                .execute(&self.st.db)
                .await?;
            step = "cache";
        }
        if step == "cache" {
            if s.cfg.browser {
                self.clear_browser_state(&s.id).await?;
            }
            self.st
                .redis
                .clone()
                .del::<_, ()>(self.st.key(&format!("changes:{}:{}", s.team, s.id)))
                .await?;
            sqlx::query("UPDATE deletion_receipts SET phase='metadata' WHERE sid=$1")
                .bind(&s.id)
                .execute(&self.st.db)
                .await?;
            step = "metadata";
        }
        if step != "metadata" {
            return Err(Fault::conflict("清理阶段未知"));
        }
        self.tombstone(s, action, rid).await
    }
}

pub async fn report(c: &Call) -> Result<V> {
    let admin = c.user.admin();
    if !admin && !c.user.owner() && c.user.access != "editor" {
        return Err(Fault::denied());
    }
    let sid = c.q("sid");
    let team = observe::team(c);
    let query = c.q("ticket");
    // 先锁住仍可操作的实例。删除事务更新状态并写回执，等锁后若已切换，就一定能从下一次查询读到工单。
    if !sid.is_empty() && query.is_empty() {
        let mut tx = c.st.db.begin().await?;
        if let Some(doc) = sqlx::query_scalar::<_, V>(
            "SELECT doc FROM sessions WHERE id=$1 AND ($2::text IS NULL OR team=$2)
            AND state NOT IN ('deleting','deleted') FOR SHARE",
        )
        .bind(sid)
        .bind(team)
        .fetch_optional(&mut *tx)
        .await?
        {
            let s: Session = serde_json::from_value(doc)?;
            if !admin && (s.cfg.warm.is_some() || s.cfg.trial || !c.user.visible(&s.cfg.exclusive))
            {
                return Err(Fault::absent());
            }
            let inventory = scope(&mut tx, &s).await?;
            tx.commit().await?;
            // 自动暂停可能因后台任务或续期延后，只展示已确定的上限及当前租期，不承诺预计清理时间。
            let plan = json!({"sandboxID":sid,"state":s.state,"scope":inventory,"leaseUntil":(s.state=="running").then_some(s.deadline),
            "releaseAt":s.life_limit(),"expiresAt":matches!(s.state.as_str(), "paused"|"failed"|"interrupted").then_some(s.expires),"autoPause":s.cfg.auto_pause,
            "autoResume":s.cfg.auto_wake && !s.disk_paused,"retentionSeconds":s.cfg.retention,"diskOnly":s.disk_paused,
            "hasEnvironment":!s.cfg.env.is_empty()});
            return Ok(json!({"receipts":[],"plan":plan}));
        }
    }
    // 查询工单不能走实例鉴权路径，完成时实例已不可访问。直接复验工作区和独占主体。
    let rows: Vec<V> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'id',r.id,'sandboxID',r.sid,'team',r.team,'requestID',r.rid,'cause',r.cause,
        'startedAt',r.started,'dueAt',r.due_at,'phase',r.phase,'attempts',r.attempts,'scope',r.kept,
        'retryAt',r.retry_at,'fault',r.fault,'completedAt',r.completed,
        'expiresAt',r.completed+7776000,'revision',s.revision)
        FROM deletion_receipts r LEFT JOIN sessions s ON s.id=r.sid AND s.state='deleting'
        WHERE ($1::text IS NULL OR r.team=$1) AND ($2 OR r.audience IN ('',$3))
          AND ($4='' OR r.sid=$4) AND ($5='' OR r.id=$5)
        ORDER BY r.completed IS NULL DESC,r.started DESC LIMIT 200",
    )
    .bind(team)
    .bind(admin)
    .bind(digest(c.user.subject()))
    .bind(sid)
    .bind(query)
    .fetch_all(&c.st.db)
    .await?;
    if rows.is_empty() && (!query.is_empty() || !sid.is_empty()) {
        return Err(Fault::absent());
    }
    Ok(json!({"receipts":rows,"plan":null}))
}
