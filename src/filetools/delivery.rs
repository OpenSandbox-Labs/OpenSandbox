//! 分段上传只写受限的共享存储。文件校验通过之前 Guest 里没有半成品。
//! 主动导出的版本有独立的生命周期，实例删除不会改变已交付的字节。
use super::*;
const LIMIT: usize = 8 * 1024 * 1024;

pub async fn manage(c: &Call, p: &[&str]) -> Result<Response> {
    // 访问范围发生变化后，旧授权导出的内容仅由工作区所有者取回。
    let authority = digest(format!(
        "{}:{}:{}",
        c.user.env_id(),
        c.user.grant,
        c.user.epoch
    ));
    let owner = authority.as_str();
    match (c.method.as_str(), p) {
        ("POST", ["sandboxes", _, kind @ ("artifacts" | "file-uploads")]) => {
            let body = c.body()?;
            let path = body["path"].as_str().unwrap_or_default();
            let exporting = *kind == "artifacts";
            let expected = revision(&body)?;
            let info = file_info(c, path, !exporting).await?;
            let version = info["version"].as_str().ok_or_else(Fault::busy)?;
            if expected.is_some_and(|v| v != version) {
                return Err(Fault::conflict("文件已变化，请重新获取版本"));
            }
            let size = if exporting {
                info["size"].as_u64().ok_or_else(Fault::busy)? as usize
            } else {
                int(&body["size"], -1, 1, LIMIT as i64)? as usize
            };
            if size > LIMIT {
                return Err(Fault::new(413, "size", "单个交付物上限 8 MiB"));
            }
            let ttl = if exporting {
                int(&body["expiresIn"], 3600, 1, 86400)?
            } else {
                int(&body["expiresIn"], 600, 1, 900)?
            };
            let mut data = Vec::new();
            let hash = if exporting {
                while data.len() < size {
                    let length = (size - data.len()).min(MIB as usize);
                    let task = json!({"op":"read","path":path,"offset":data.len(),"length":length,"version":version});
                    let bytes = decode(&c.job(&c.sid, "observe", task).route(&c.st).await?)?;
                    if bytes.len() != length {
                        return Err(Fault::worker("分段长度不一致，已取消导出"));
                    }
                    data.extend_from_slice(&bytes);
                }
                digest(&data)
            } else {
                body["sha256"]
                    .as_str()
                    .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(|| Fault::bad("需要完整文件的 SHA-256"))?
                    .to_ascii_lowercase()
            };
            let kind = if exporting { "artifact" } else { "upload" };
            let uid = id(kind);
            let mut tx = c.st.db.begin().await?;
            quota::account_lock(&mut tx, &c.user.account, true).await?;
            crate::governance::lock_running(&mut tx, c).await?;
            // 按声明大小预占，不能通过并发创建空上传绕过总量限制。
            let (count, reserved): (i64, i64) = sqlx::query_as(
                "SELECT count(*),coalesce(sum(size),0) FROM file_blobs b
                JOIN teams t ON t.id=b.team WHERE t.account=$1 AND b.expires>$2",
            )
            .bind(&c.user.account)
            .bind(now())
            .fetch_one(&mut *tx)
            .await?;
            if count >= 32 || reserved + size as i64 > 64 * MIB as i64 {
                return Err(Fault::quota("上传及交付物（32 项、64 MiB）"));
            }
            let start = now();
            let expiry = start + ttl as f64;
            sqlx::query("INSERT INTO file_blobs(id,team,sid,creator,kind,path,version,size,sha256,data,created,expires)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
                .bind(&uid).bind(&c.user.team).bind(&c.sid).bind(owner).bind(kind).bind(path).bind(version)
                .bind(size as i32).bind(&hash).bind(&data).bind(start).bind(expiry).execute(&mut *tx).await?;
            crate::store::audit_tx(
                &mut tx,
                &c.user,
                if exporting {
                    "artifact.export"
                } else {
                    "upload.start"
                },
                &uid,
                "单文件交付",
                &c.rid,
            )
            .await?;
            tx.commit().await?;
            Ok(created(
                json!({"id":uid,"source":c.sid,"path":path,"version":version,"size":size,"sha256":hash,
                "offset":data.len(),"created":start,"expiresAt":expiry}),
            ))
        }
        ("PUT", ["sandboxes", _, "file-uploads", id]) => {
            let offset = c
                .q("offset")
                .parse::<i32>()
                .ok()
                .filter(|n| *n >= 0)
                .ok_or_else(|| Fault::bad("需要正确的字节偏移量"))?;
            if c.raw.is_empty() || c.raw.len() > MIB as usize {
                return Err(size_error());
            }
            // 追加与偏移检查在同一 SQL 中完成，网络重试不会重复拼接分段。
            let new:i32=sqlx::query_scalar("UPDATE file_blobs SET data=data||$5::bytea
                WHERE team=$1 AND sid=$2 AND id=$3 AND creator=$4 AND kind='upload' AND expires>$6
                AND octet_length(data)=$7 AND octet_length(data)+octet_length($5::bytea)<=size RETURNING octet_length(data)")
                .bind(&c.user.team).bind(&c.sid).bind(id).bind(owner).bind(&c.raw[..]).bind(now()).bind(offset)
                .fetch_optional(&c.st.db).await?.ok_or_else(||Fault::conflict("上传不存在、偏移量不一致或超出总长度"))?;
            Ok(ok(json!({"offset":new})))
        }
        ("GET", ["sandboxes", _, "file-uploads", id]) => {
            let status: V = sqlx::query_scalar(
                "SELECT jsonb_build_object('offset',octet_length(data),'size',size,'path',path,
                'sha256',sha256,'version',version,'expiresAt',expires) FROM file_blobs
                WHERE team=$1 AND sid=$2 AND id=$3 AND creator=$4 AND kind='upload' AND expires>$5",
            )
            .bind(&c.user.team)
            .bind(&c.sid)
            .bind(id)
            .bind(owner)
            .bind(now())
            .fetch_one(&c.st.db)
            .await?;
            Ok(ok(status))
        }
        ("POST", ["sandboxes", _, "file-uploads", id, "commit"]) => {
            let mut args = json!({"id":id,"creator":owner});
            if let Some(generation) = c.body()?.get("expectedGeneration") {
                args["expectedGeneration"] = json!(
                    generation
                        .as_u64()
                        .ok_or_else(|| Fault::bad("expectedGeneration 必须为非负整数"))?
                );
            }
            let out = c.job(&c.sid, "commit_upload", args).route(&c.st).await?;
            Ok(ok(out))
        }
        ("GET", ["artifacts"]) => {
            // 只向创建人和工作区所有者展示显式导出的清单，拒绝只读成员和其他 API 密钥。
            let rows:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'source',sid,'path',path,'version',version,
                'size',size,'sha256',sha256,'created',created,'expiresAt',expires) FROM file_blobs
                WHERE team=$1 AND kind='artifact' AND (creator=$2 OR $3) AND expires>$4 ORDER BY created DESC")
                .bind(&c.user.team).bind(owner).bind(c.user.owner()).bind(now()).fetch_all(&c.st.db).await?;
            Ok(ok(json!(rows)))
        }
        ("GET", ["artifacts", id]) => {
            let (data, hash): (Vec<u8>, String) = sqlx::query_as(
                "SELECT data,sha256 FROM file_blobs
                WHERE team=$1 AND kind='artifact' AND id=$2 AND (creator=$3 OR $4) AND expires>$5",
            )
            .bind(&c.user.team)
            .bind(id)
            .bind(owner)
            .bind(c.user.owner())
            .bind(now())
            .fetch_one(&c.st.db)
            .await?;
            if !equal(&hash, &digest(&data)) {
                return Err(Fault::worker("交付物摘要校验失败"));
            }
            if c.headers.contains_key("if-match")
                && header(&c.headers, "if-match") != format!("\"{hash}\"")
            {
                return Err(Fault::new(412, "version", "交付物版本不匹配"));
            }
            let size = data.len() as u64;
            if c.headers.contains_key("range") {
                let Some((start, len)) = range(header(&c.headers, "range"), size)
                    .filter(|_| c.headers.get_all("range").iter().count() == 1)
                else {
                    return Ok(invalid_range(size));
                };
                return content(
                    data[start as usize..(start + len) as usize].to_vec(),
                    size,
                    Some(start),
                    &hash,
                );
            }
            content(data, size, None, &hash)
        }
        ("DELETE", ["sandboxes", _, "file-uploads", id] | ["artifacts", id]) => {
            let artifact = p[0] == "artifacts";
            sqlx::query(
                "DELETE FROM file_blobs WHERE team=$1 AND kind=$2 AND id=$3 AND (creator=$4 OR $5)
                AND ($6 OR sid=$7) RETURNING id",
            )
            .bind(&c.user.team)
            .bind(if artifact { "artifact" } else { "upload" })
            .bind(id)
            .bind(owner)
            .bind(c.user.owner())
            .bind(artifact)
            .bind(&c.sid)
            .fetch_one(&c.st.db)
            .await?;
            c.st.audit(
                &c.user,
                if artifact {
                    "artifact.delete"
                } else {
                    "upload.cancel"
                },
                id,
                "移除交付物或上传",
                &c.rid,
            )
            .await?;
            Ok(empty())
        }
        _ => Err(Fault::absent()),
    }
}

pub async fn claim_upload(st: &Store, s: &Session, args: &V) -> Result<V> {
    if s.state != "running" {
        return Err(Fault::conflict("请先恢复实例再提交，已上传的数据仍保留"));
    }
    // 续传可跨暂停。调用者显式绑定一代时，在实例锁内检查，旧代迟到提交不能消费分片或写入新实例。
    if let Some(expected) = args.get("expectedGeneration")
        && expected.as_u64() != Some(s.generation)
    {
        return Err(Fault::conflict("实例代次已变化，请重新确认目标文件"));
    }
    // Worker 持有实例锁，数据库一次性领取完整且已校验的字节。取消与提交只能有一个成功。
    let (path,version,data):(String,String,Vec<u8>)=sqlx::query_as("DELETE FROM file_blobs
        WHERE team=$1 AND sid=$2 AND id=$3 AND creator=$4 AND kind='upload' AND expires>$5 AND size=octet_length(data)
        AND sha256=encode(sha256(data),'hex') RETURNING path,version,data")
        .bind(&s.team).bind(&s.id).bind(args["id"].as_str()).bind(args["creator"].as_str()).bind(now())
        .fetch_optional(&st.db).await?.ok_or_else(||Fault::conflict("上传不存在、尚未完成或 SHA-256 不匹配"))?;
    Ok(json!({"op":"write","data":B64.encode(data),"path":path,"version":version}))
}
