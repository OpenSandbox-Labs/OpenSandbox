//! 归档只由浏览器或 SDK 上传到 MinIO。对象名、分片尺寸和任务归属由平台确定。
use super::*;
const PART: u64 = 16 * MIB;
pub(super) fn key(uid: &str) -> String {
    format!("imports/{uid}.tar")
}

pub(super) fn check_size(rules: &V, size: u64) -> Result<()> {
    if size > rules["uploadGiB"].as_u64().unwrap() << 30 {
        return Err(Fault::new(413, "size", "归档超过工作区上传上限"));
    }
    Ok(())
}
fn unavailable<E>(_: E) -> Fault {
    Fault::new(503, "storage", "对象存储上传失败")
}

pub(super) async fn start(c: &Call, uid: String, size: u64) -> Result<V> {
    let object = key(&uid);
    let started = tokio::task::spawn_blocking(move || artifact::multipart_start(&object))
        .await
        .map_err(unavailable)?;
    let upload = match started {
        Ok(upload) => upload,
        Err(e) => {
            sqlx::query("DELETE FROM image_imports WHERE id=$1")
                .bind(&uid)
                .execute(&c.st.db)
                .await?;
            return Err(unavailable(e));
        }
    };
    sqlx::query("UPDATE image_imports SET upload_id=$2 WHERE id=$1 RETURNING id")
        .bind(&uid)
        .bind(&upload)
        .fetch_one(&c.st.db)
        .await?;
    let mut urls = vec![];
    for i in 0..size.div_ceil(PART) {
        urls.push(
            artifact::multipart_url(
                &key(&uid),
                &upload,
                i as u32 + 1,
                (size - i * PART).min(PART),
            )
            .map_err(unavailable)?,
        );
    }
    Ok(json!({"id":uid,"partSize":PART,"urls":urls}))
}

pub(super) async fn finish(c: &Call, uid: &str, abort: bool) -> Result<V> {
    let rules = policy::effective(&c.st, &c.user.team).await?;
    let mut tx = c.st.db.begin().await?;
    // 锁住同一上传，避免完成、撤销和过期清理并发。绝不接受客户端指定的桶、对象或 S3 会话。
    let row=sqlx::query("SELECT state,issuer,upload_size,upload_id,created FROM image_imports WHERE id=$1 AND team=$2 AND upload_size IS NOT NULL FOR UPDATE")
        .bind(uid).bind(&c.user.team).fetch_one(&mut *tx).await?;
    let mut state: V = row.get("state");
    if !c.user.owner() && row.get::<Option<&str>, _>("issuer") != Some(&c.user.actor) {
        return Err(Fault::denied());
    }
    if state["status"] != "uploading" {
        return Err(Fault::conflict("上传已结束"));
    }
    let upload = row
        .get::<Option<String>, _>("upload_id")
        .ok_or_else(Fault::absent)?;
    let object = key(uid);
    if abort {
        tokio::task::spawn_blocking(move || artifact::multipart_abort(&object, &upload))
            .await
            .map_err(unavailable)?
            .map_err(unavailable)?;
        artifact::remove_async(&key(uid))
            .await
            .map_err(unavailable)?;
        sqlx::query("DELETE FROM image_imports WHERE id=$1")
            .bind(uid)
            .execute(&mut *tx)
            .await?;
        state["status"] = json!("aborted");
    } else {
        permitted(&rules, &V::Null)?;
        let size = row.get::<i64, _>("upload_size") as u64;
        check_size(&rules, size)?;
        if now() - row.get::<f64, _>("created") > 3600. {
            return Err(Fault::conflict("上传已过期"));
        }
        let tags: Vec<String> = serde_json::from_value(c.body()?["etags"].clone())?;
        if tags.len() as u64 != size.div_ceil(PART)
            || tags.iter().any(|tag| {
                let t = tag.trim_matches('"');
                t.len() != 32 || !t.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err(Fault::bad("分片数量或 ETag 无效"));
        }
        // 完成后若数据库提交中断，重试可复用已经封存的唯一对象，仍须检查真实长度。
        let actual = tokio::task::spawn_blocking(move || {
            if !artifact::exists(&object)? {
                artifact::multipart_complete(&object, &upload, &tags)?;
            }
            artifact::object_size(&object)
        })
        .await
        .map_err(unavailable)?
        .map_err(|_| Fault::conflict("请检查上传分片和 ETag"))?;
        if actual != size {
            return Err(Fault::bad("归档长度不匹配"));
        }
        state["status"] = json!("queued");
        state["stage"] = json!("queued");
        state["logs"] = json!(["queued"]);
        sqlx::query("UPDATE image_imports SET state=$2,upload_id=NULL WHERE id=$1")
            .bind(uid)
            .bind(&state)
            .execute(&mut *tx)
            .await?;
    }
    audit_tx(
        &mut tx,
        &c.user,
        "template.upload",
        uid,
        if abort { "abort" } else { "complete" },
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(state)
}

pub(super) async fn cleanup(st: &Store) -> anyhow::Result<()> {
    for _ in 0..16 {
        let mut tx = st.db.begin().await?;
        let Some(row)=sqlx::query("SELECT id,upload_id,state->>'status' AS status FROM image_imports WHERE upload_size IS NOT NULL AND
        (state->>'status'='ready' OR (state->>'status'='failed' AND created<$1) OR (state->>'status'='uploading' AND created<$2))
        ORDER BY created LIMIT 1 FOR UPDATE SKIP LOCKED").bind(now()-86400.).bind(now()-3600.).fetch_optional(&mut *tx).await? else{break};
        let uid: &str = row.get("id");
        if let Some(upload) = row.get::<Option<String>, _>("upload_id") {
            let object = key(uid);
            tokio::task::spawn_blocking(move || artifact::multipart_abort(&object, &upload))
                .await??;
        }
        artifact::remove_async(&key(uid)).await?;
        if row.get::<&str, _>("status") == "uploading" {
            sqlx::query("DELETE FROM image_imports WHERE id=$1")
                .bind(uid)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("UPDATE image_imports SET upload_size=NULL WHERE id=$1")
                .bind(uid)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
