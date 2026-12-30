//! 删除工单持有待发布卷的 ID。只有完整复制且通过配额检查后，团队才看得到这个卷。
use crate::{
    checkpoint::{Checkpoint, remote},
    disk,
    model::*,
    quota,
    store::{Store, Tx, audit_tx},
    worker::Worker,
};
use serde_json::{Value as V, json};
use std::{
    path::Path,
    process::{Command, Stdio},
};

fn clone_project(work: &Path, dest: &Path) -> Result<()> {
    disk::xfs::space(work)?;
    // 两个独立的 XFS 项目只共享数据块。禁止跨盘退回全量复制，不能跟随客体软链。
    let status = Command::new("/usr/bin/timeout")
        .args([
            "-k",
            "5s",
            "90s",
            "/usr/bin/cp",
            "-a",
            "--one-file-system",
            "--reflink=always",
            "--",
        ])
        .arg(work.join("."))
        .arg(dest)
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(Fault::worker("工作盘写时复制失败"));
    }
    Ok(())
}

impl Worker {
    pub(crate) async fn retain_workspace(&self, s: &Session) -> Result<()> {
        if !s.cfg.keep_workspace || s.cfg.trial || s.cfg.warm.is_some() {
            return Ok(());
        }
        // 原始原因由删除工单固定。失败的创建和预热没有交付工作盘，重试时不能误转为保留。
        let (kept, rid): (V, String) = sqlx::query_as(
            "UPDATE deletion_receipts r SET kept=CASE
               WHEN r.cause IN ('delete','expired','lease_end','lifetime_end')
               THEN jsonb_build_object('retainedVolumeID',$1::text)||r.kept ELSE r.kept END
             FROM sessions s JOIN nodes n ON n.id=s.node
             WHERE r.sid=$2 AND r.team=$3 AND r.phase='workspace' AND s.id=r.sid AND s.team=r.team
               AND s.account=$4 AND s.state='deleting' AND s.revision=$5 AND n.id=$6 AND n.instance=$7
             RETURNING r.kept,r.rid",
        )
        .bind(id("vol"))
        .bind(&s.id)
        .bind(&s.team)
        .bind(&s.account)
        .bind(s.revision)
        .bind(&self.st.node)
        .bind(&self.st.instance)
        .fetch_one(&self.st.db)
        .await?;
        let Some(uid) = kept["retainedVolumeID"].as_str() else {
            return Ok(());
        };
        // 已发布的卷可能已被使用、改名或主动删除。后续回收重试不再操作其内容。
        if kept["retainedReady"] == true {
            return Ok(());
        }
        let size = s.cfg.shape.disk;
        crate::catalog::check_workspace(&s.cfg, size)?;
        let title = format!("workspace-{}", s.id);
        name(&title)?;
        let path = self.e.volume(uid, false)?;
        let mut tx = self.st.db.begin().await?;
        // 只锁定本工单，复制或解包期间不持有账号配额锁。接管者必须重新检查发布状态。
        let ready: bool = sqlx::query_scalar(
            "SELECT coalesce(kept->>'retainedReady'='true',false) FROM deletion_receipts
             WHERE sid=$1 AND team=$2 AND phase='workspace' AND kept->>'retainedVolumeID'=$3 FOR UPDATE",
        )
        .bind(&s.id)
        .bind(&s.team)
        .bind(uid)
        .fetch_one(&mut *tx)
        .await?;
        if ready {
            return Ok(());
        }
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM objects WHERE id=$1 OR (team=$2 AND kind='volume' AND name=$3))",
        )
        .bind(uid)
        .bind(&s.team)
        .bind(&title)
        .fetch_one(&mut *tx)
        .await?;
        if occupied {
            return Err(Fault::conflict("保留卷名称已被占用，请先处理同名卷"));
        }
        let dest = path.clone();
        let source = s.clone();
        let publish = async {
            self.io(move |e| {
                // 只重建稳定 ID 对应的未发布项目，不能按名称认领或覆盖别的卷。
                disk::xfs::remove(&dest)?;
                disk::xfs::create(&dest, size)?;
                if source.size > 0 {
                    // 暂停后可能只恢复了一部分，使用当前代次的已验证检查点。
                    let snap = e.snapshot(&source.id);
                    remote::fetch(&remote::prefix(&source), &snap, &source.checkpoint_hashes)?;
                    Checkpoint::of(&source).load(&snap, !source.disk_paused, Some(&dest), None)?;
                } else {
                    clone_project(&e.work(&source.id), &dest)?;
                }
                disk::xfs::space(&dest)?;
                Ok(())
            })
            .await?;
            self.publish_retained(&mut tx, s, uid, &title, size, &rid)
                .await
        }
        .await;
        if let Err(err) = publish {
            self.io(move |_| disk::xfs::remove(&path)).await?;
            return Err(err);
        }
        // 提交回执丢失不代表提交失败，不能在这里回滚目录。下次凭工单状态裁决。
        tx.commit().await?;
        Ok(())
    }

    async fn publish_retained(
        &self,
        tx: &mut Tx<'_>,
        s: &Session,
        uid: &str,
        title: &str,
        size: i64,
        rid: &str,
    ) -> Result<()> {
        quota::resource(tx, &s.account, "volume", size).await?;
        let pool: String = sqlx::query_scalar(
            "SELECT n.pool FROM nodes n JOIN pools p ON p.id=n.pool JOIN teams t ON t.account=$3 AND t.id=$4
             WHERE n.id=$1 AND n.instance=$2 AND t.enabled AND (p.accounts='[]'::jsonb OR p.accounts ? $3)
             FOR SHARE OF n,p,t",
        )
        .bind(&self.st.node)
        .bind(&self.st.instance)
        .bind(&s.account)
        .bind(&s.team)
        .fetch_one(&mut **tx)
        .await?;
        let actor = User {
            account: s.account.clone(),
            team: s.team.clone(),
            actor: "system/retain-workspace".into(),
            ..Default::default()
        };
        Store::add(
            tx,
            &actor,
            "volume",
            uid,
            title,
            json!({
                "status":"ready","sizeMB":size,"node":self.st.node,"pool":pool,"type":"local",
                "shareable":false,"createdBy":actor.actor,"accessRevision":0,"mountBlocked":false,
                "readOnly":false,"_initialized":true,"source":s.id
            }),
        )
        .await?;
        audit_tx(tx, &actor, "volume.retain", uid, title, rid).await?;
        sqlx::query(
            "UPDATE deletion_receipts SET kept=kept||jsonb_build_object(
             'retainedReady',true,'volumes',coalesce((kept->>'volumes')::int,0)+1)
             WHERE sid=$1 AND team=$2",
        )
        .bind(&s.id)
        .bind(&s.team)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}
