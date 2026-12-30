use crate::{
    catalog,
    checkpoint::{Checkpoint, remote},
    disk,
    lifecycle::elapsed,
    model::*,
    quota,
    store::{Store, audit_tx},
    worker::{Job, Worker},
};
use serde_json::{Value as V, json};
use std::{fs, time::Instant};

pub fn snapshot_segment(value: &str) -> bool {
    safe_id(value)
        && value.len() <= 64
        && value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

pub fn snapshot_name(s: &str) -> Result<String> {
    let (base, tag) = s.split_once(':').unwrap_or((s, "default"));
    if !snapshot_segment(base)
        || !snapshot_segment(tag)
        || tag == "latest"
        || base == "sqlite"
        || catalog::builtins().iter().any(|t| t["id"] == base)
    {
        return Err(Fault::bad(
            "快照名称或标签无效，不能使用内置模板名或保留标签 latest",
        ));
    }
    Ok(format!("{base}:{tag}"))
}

pub fn snapshot_memory(args: &V) -> Result<bool> {
    // E2B SDK 会把 mode 转为 memory。直接 HTTP 调用也可使用同一组模式名。
    let mode = match args.get("mode") {
        None => None,
        Some(v) if v == "full" => Some(true),
        Some(v) if v == "filesystem" || v == "disk" => Some(false),
        _ => return Err(Fault::bad("快照模式必须为 full 或 filesystem")),
    };
    if args.get("memory").is_some()
        && args.get("keepMemory").is_some()
        && args["memory"] != args["keepMemory"]
    {
        return Err(Fault::bad("memory 与 keepMemory 冲突"));
    }
    match args.get("memory").or_else(|| args.get("keepMemory")) {
        Some(v) if !v.is_boolean() || mode.is_some_and(|m| v != m) => {
            Err(Fault::bad("memory 必须为布尔值且不能与 mode 冲突"))
        }
        Some(v) => Ok(v == true),
        None => Ok(mode.unwrap_or(true)),
    }
}

pub async fn snapshot_item(st: &Store, team: &str, tag: &str) -> Result<V> {
    let key = tag.replace("%3A", ":").replace("%3a", ":");
    match st.item(team, "snapshot", &key).await {
        Err(e) if e.code == 404 && !key.contains(':') => {
            st.item(team, "snapshot", &format!("{key}:default")).await
        }
        other => other,
    }
}

pub fn snapshot_view(user: &User, mut item: V) -> V {
    item["visibility"] = json!(if item["_cfg"]["exclusive"]
        .as_str()
        .unwrap_or_default()
        .is_empty()
    {
        "workspace"
    } else {
        "private"
    });
    // 目录仍可显示状态和占用，不向查看者或失去密文授权的成员暴露业务标签及原挂载路径。
    let restricted = user.access == "viewer"
        || (!user.secret_access()
            && !serde_json::from_value::<Config>(item["_cfg"].take())
                .is_ok_and(|cfg| user.check_env(&cfg).is_ok()));
    if restricted && let Some(fields) = item.as_object_mut() {
        fields.remove("volumeMounts");
        fields.remove("metadata");
        fields.insert("restricted".into(), json!(true));
    }
    public(item)
}

pub async fn edit_snapshot(st: &Store, user: &User, tag: &str, args: &V, rid: &str) -> Result<V> {
    let item = snapshot_item(st, &user.team, tag).await?;
    user.check_env(&serde_json::from_value(item["_cfg"].clone())?)?;
    let id = item["id"].as_str().ok_or_else(Fault::absent)?;
    let now = now();
    let mut patch = json!({"updatedAt":now});
    if let Some(duration) = args.get("retentionSeconds") {
        let seconds = int(duration, 86400, 60, 2592000)?;
        patch["retentionSeconds"] = json!(seconds);
        patch["expiresAt"] = json!(now + seconds as f64);
    }
    if let Some(metadata) = args.get("metadata") {
        patch["metadata"] = json!(catalog::metadata(metadata)?);
    }
    if args.as_object().is_none_or(|map| {
        map.is_empty()
            || map
                .keys()
                .any(|k| !matches!(k.as_str(), "retentionSeconds" | "metadata"))
    }) {
        return Err(Fault::bad("只允许修改快照保留期或元数据"));
    }
    let mut tx = st.db.begin().await?;
    let updated: V = sqlx::query_scalar(
        "UPDATE objects SET data=data||$3, updated=$4
        WHERE team=$1 AND id=$2 AND kind='snapshot' AND data->>'status'='ready'
        AND (data->>'expiresAt')::float8>$4 RETURNING data",
    )
    .bind(&user.team)
    .bind(id)
    .bind(patch)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fault::conflict("快照已过期或不可修改"))?;
    audit_tx(&mut tx, user, "snapshot.update", id, "", rid).await?;
    tx.commit().await?;
    Ok(public(updated))
}

// 预览与删除复用同一条引用查询。暂停和恢复中的实例、构建回退版本同样依赖原卷。
pub async fn volume_references(
    conn: &mut sqlx::PgConnection,
    team: &str,
    uid: &str,
) -> Result<Vec<V>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('kind','sandbox','id',id,'active',active)
        FROM sessions WHERE team=$1 AND state<>'deleted' AND doc->'cfg'->'mounts' @> $2::jsonb
        UNION ALL SELECT jsonb_build_object('kind',kind,'id',id) FROM objects WHERE team=$1
        AND kind IN ('snapshot','template') AND (data->'_cfg'->'mounts' @> $2::jsonb
        OR data->'volumeMounts' @> $3::jsonb OR data->'_fallback'->'volumeMounts' @> $3::jsonb)",
    )
    .bind(team)
    .bind(json!([{"id":uid}]))
    .bind(json!([{"name":uid}]))
    .fetch_all(conn)
    .await?)
}

fn volume_space(path: &std::path::Path, shared: bool) -> Result<(u64, u64)> {
    if shared {
        disk::juice::space(path)
    } else {
        disk::xfs::space(path)
    }
}

impl Worker {
    pub async fn capture(
        &self,
        s: &mut Session,
        args: &V,
        rid: &str,
        batch_fork: bool,
    ) -> Result<V> {
        let live = s.state == "running";
        if (!live && s.state != "paused") || s.inflight {
            return Err(Fault::conflict("当前状态不可创建快照"));
        }
        // 仅允许同实例暂停恢复浏览器。公开给整个工作区的快照与分叉不得带出临时资料和登录态。
        if s.cfg.browser && (!live || self.browser_open(s).await?) {
            return Err(Fault::conflict(
                "快照和克隆不能携带浏览器登录态。请在实例运行时关闭浏览器后重试",
            ));
        }
        let uid = snapshot_id();
        // 无名快照只公开 ID，内部仍用唯一名称满足对象目录约束。
        let anonymous = args.get("name").is_none() || args["name"] == "";
        let label = if anonymous {
            uid.clone()
        } else {
            snapshot_name(label(args, "name", 129)?)?
        };
        let retention = int(&args["retentionSeconds"], 604800, 60, 2592000)?;
        let memory = snapshot_memory(args)?;
        if memory && s.disk_paused {
            return Err(Fault::conflict("只盘暂停没有可用的内存，请选择只盘模式"));
        }
        let metadata = catalog::metadata(&args["metadata"])?;
        let user = User {
            account: s.account.clone(),
            team: s.team.clone(),
            ..Default::default()
        };
        let mut tx = self.st.db.begin().await?;
        // 按可恢复的逻辑容量预留，压缩、去重和并发创建均不改变租户的配额成本。
        let reserved = s.cfg.shape.disk + if memory { s.cfg.shape.memory } else { 0 };
        quota::resource(&mut tx, &s.account, "snapshot", reserved).await?;
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM objects WHERE team=$1 AND kind='template'
            AND name IN ($2,split_part($2,':',1)))",
        )
        .bind(&s.team)
        .bind(&label)
        .fetch_one(&mut *tx)
        .await?;
        if taken {
            return Err(Fault::conflict("快照名与已有模板冲突"));
        }
        // 命名快照与分叉封存工作目录内容。附加卷仍是引用，外接 HOME 不继承写入权限。
        let mut cfg = s.cfg.clone();
        cfg.mounts.retain(|m| m.path != "/home/user");
        cfg.keep_workspace = false;
        let mut data = merge(
            s.cfg.shape.value(),
            json!({"source":s.id,"template":s.cfg.template,"node":s.node,"anonymous":anonymous,
            "visibility":if s.cfg.exclusive.is_empty(){"workspace"}else{"private"},
            "edition":s.cfg.edition,"status":"creating","generation":s.generation,"_cfg":cfg,
            "sizeMB":reserved,"mode":if memory{"full"}else{"filesystem"},"memory":memory,"metadata":metadata,
            "build":s.cfg.build,"image":s.cfg.image,"volumePolicy":"reference","volumeMounts":cfg.mounts,
            "retentionSeconds":retention,"expiresAt":now()+retention as f64,"encryption":"AES-256-GCM"}),
        );
        if batch_fork && live && memory && anonymous {
            data["_batchFork"] = json!(true);
        }
        Store::add(&mut tx, &user, "snapshot", &uid, &label, data).await?;
        tx.commit().await?;
        let started = Instant::now();
        let result = async {
            let dir = self.e.named(&uid);
            // 在线快照只冻结源实例，保留原进程与代次。带专用桥接进程的实例仍走完整暂停和恢复。
            let in_place = !s.light_sleep && !s.cfg.browser && !s.cfg.desktop
                && s.cfg.network["_proxy"] != true && s.cfg.network.get("transparent").is_none();
            let size = if live && (!memory || in_place) {
                let used = self.usage(&s.id).await?;
                let extra = if memory { used.memory_bytes * 2 + 96 * MIB } else { 32 * MIB };
                let _space = self.reserve_space(used.disk_bytes + extra)?;
                if memory {
                    self.streams.close(&s.id, None).await;
                }
                self.st
                    .save(s, "copying", "snapshot_freeze", rid, 0)
                    .await?;
                let copy = s.clone();
                let result = self.io(move |e| e.capture_copy(&copy, &dir, memory)).await;
                if result.is_err() {
                    let id = s.id.clone();
                    self.io(move |e| e.unfreeze(&id)).await?;
                }
                self.st
                    .save(s, "running", "snapshot_thaw", rid, elapsed(started))
                    .await?;
                result?
            } else {
                if live {
                    self.pause(s, "snapshot_pause", rid, true).await?;
                }
                let copied = async {
                    let _space = self.reserve_space(s.size + 8 * MIB)?;
                    let copy = s.clone();
                    self.io(move |e| {
                        remote::fetch(&remote::prefix(&copy), &e.snapshot(&copy.id), &copy.checkpoint_hashes)?;
                        // 活跃实例刚刚密封的完整快照由源恢复再次认证。只读复用同一代密文，
                        // 源恢复后仅移除原目录项，分支的可写盘和内存仍分别恢复。
                        if live && memory && let Some(pin) = remote::pin(&e.snapshot(&copy.id), dir.parent().ok_or_else(Fault::busy)?, true) {
                            fs::rename(pin.path(), &dir)?;
                            return Ok(copy.size);
                        }
                        Checkpoint::of(&copy).duplicate(
                            &e.snapshot(&copy.id),
                            &dir,
                            !copy.disk_paused,
                            memory,
                        )
                    })
                    .await
                }
                .await;
                // 复制或空间预留失败也要先恢复源。原会话的运行名额始终保留。
                if live {
                    self.st.save(s, "resuming", "restore_begin", rid, 0).await?;
                    self.restore(s, "snapshot_resume", rid, None, Instant::now())
                        .await?;
                }
                copied?
            };
            let prefix = format!("snapshots/{uid}");
            let dest = self.e.named(&uid);
            let hashes = self.io(move |_| remote::upload(&prefix, &dest, memory)).await?;
            let state = s.state.clone();
            self.st
                .save(s, &state, "snapshot", rid, elapsed(started))
                .await?;
            let item = self
                .st
                .update(
                    &s.team,
                    "snapshot",
                    &uid,
                    json!({"_hashes":hashes,"status":"ready","size":size,"expiresAt":now()+retention as f64}),
                )
                .await?;
            Ok(public(item))
        }
        .await;
        if result.is_err() {
            // 发布提交回包丢失时可能已经有人在恢复，只回收仍属本次创建中的制品。
            let changed = sqlx::query(
                "UPDATE objects SET data=data||jsonb_build_object('status','deleting')
                WHERE id=$1 AND data->>'status'='creating'",
            )
            .bind(&uid)
            .execute(&self.st.db)
            .await?;
            if changed.rows_affected() == 1 {
                let dest = self.e.named(&uid);
                let prefix = format!("snapshots/{uid}");
                self.io(move |_| {
                    remote::remove(&prefix)?;
                    disk::remove(&dest)
                })
                .await?;
                self.st.remove(&s.team, "snapshot", &uid).await?;
            }
        }
        result
    }

    pub async fn mount_volumes(&self, s: &Session) -> Result<()> {
        if s.cfg.mounts.is_empty() {
            return Ok(());
        }
        let _hold = self.storage.lock().await;
        for m in &s.cfg.mounts {
            let mut tx = self.st.db.begin().await?;
            self.open_volume(&mut tx, s, m).await?;
            tx.commit().await?;
            if m.path == "/home/user" {
                let dir = self.e.bundle(&s.id);
                fs::create_dir_all(&dir)?;
                disk::atomic(&dir.join("home-volume"), &json!([m.id, m.shared]))?;
            }
        }
        Ok(())
    }

    // 跨 Worker 首次打开时串行分配配额。已登记的卷丢失必须显式报错，不能再创建空目录。
    pub(crate) async fn open_volume(
        &self,
        tx: &mut crate::store::Tx<'_>,
        s: &Session,
        m: &Mount,
    ) -> Result<()> {
        let row: V = sqlx::query_scalar(
            "SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='volume' FOR UPDATE",
        )
        .bind(&s.team)
        .bind(&m.id)
        .fetch_one(&mut **tx)
        .await?;
        crate::scheduler::lock_mount(tx, s, m).await?;
        let initialized = row["_initialized"] == true;
        let size = row["sizeMB"].as_i64().ok_or_else(Fault::absent)?;
        let shared = m.shared;
        let path = self.e.volume(&m.id, shared)?;
        self.io(move |_| {
            if initialized {
                if !path.is_dir() || volume_space(&path, shared)?.0 != size as u64 * MIB {
                    return Err(Fault::conflict("存储卷数据缺失或配额不一致"));
                }
            } else if shared {
                disk::juice::create(&path, size)?;
            } else {
                disk::xfs::create(&path, size)?;
            }
            Ok(())
        })
        .await?;
        if !initialized {
            sqlx::query("UPDATE objects SET data=jsonb_set(data,'{_initialized}','true') WHERE id=$1 AND team=$2 AND kind='volume'")
                .bind(&m.id).bind(&s.team).execute(&mut **tx).await?;
        }
        Ok(())
    }

    pub async fn reconcile_storage(&self) -> Result<()> {
        let rows:Vec<V>=sqlx::query_scalar("SELECT data FROM objects WHERE data->>'node'=$1 AND (
            (kind='snapshot' AND data->>'status'='creating') OR (kind='volume' AND data->>'status'='resizing'))")
            .bind(&self.st.node).fetch_all(&self.st.db).await?;
        for v in rows {
            let id = v["id"].as_str().unwrap();
            if v["kind"] == "snapshot" {
                // 快照的唯一写入者持有源会话锁。拿到锁且状态仍是创建中，代表写入者已离开。
                let Some(source) = v["source"].as_str() else {
                    continue;
                };
                let Ok(_hold) = self.guard(source).try_lock() else {
                    continue;
                };
                sqlx::query(
                    "UPDATE objects SET data=data || jsonb_build_object('status','deleting')
                    WHERE id=$1 AND data->>'status'='creating'",
                )
                .bind(id)
                .execute(&self.st.db)
                .await?;
            } else {
                let Ok(_hold) = self.storage.try_lock() else {
                    continue;
                };
                if let Some(current) = sqlx::query_scalar::<_, V>(
                    "SELECT data FROM objects WHERE id=$1
                    AND data->>'status'='resizing' AND data->>'resizeID'=$2",
                )
                .bind(id)
                .bind(v["resizeID"].as_str())
                .fetch_optional(&self.st.db)
                .await?
                    && let Err(e) = self.settle_volume(current).await
                {
                    tracing::warn!(id, reason = e.reason, "volume reconciliation")
                }
            }
        }
        Ok(())
    }

    async fn settle_volume(&self, obj: V) -> Result<V> {
        let target = obj["targetMB"].as_i64().ok_or_else(Fault::absent)?;
        let before = obj["priorMB"].as_i64().ok_or_else(Fault::absent)?;
        let uid = obj["id"].as_str().unwrap();
        let shared = obj["type"] == "shared";
        let path = self.e.volume(uid, shared)?;
        let initialized = obj["_initialized"] == true;
        let result = self
            .io(move |_| {
                if !initialized {
                    return Ok(true);
                }
                let (total, free) = volume_space(&path, shared)?;
                if total == target as u64 * MIB {
                    return Ok(true);
                }
                if target < before && total.saturating_sub(free) + MIB > target as u64 * MIB {
                    return Ok(false);
                }
                let change = if shared {
                    disk::juice::resize(&path, target)
                } else {
                    disk::xfs::resize(&path, target)
                };
                // 配额写入后若返回异常，先核对实际值再结束工单；未知状态交给后续对账。
                let actual = volume_space(&path, shared)?.0;
                if actual == target as u64 * MIB {
                    return Ok(true);
                }
                if actual == before as u64 * MIB {
                    return Ok(false);
                }
                change?;
                Err(Fault::worker("存储卷配额回读不一致"))
            })
            .await?;
        let failure = "卷无法调整到目标容量，已保留原容量和数据";
        let end = now();
        let recent = json!({"beforeMB":before,"targetMB":target,
            "durationMs":((end-obj["resizeAt"].as_f64().unwrap_or(end)).max(0.)*1000.) as u64,
            "reason":(!result).then_some(failure)});
        let item:V=sqlx::query_scalar("UPDATE objects SET data=(data-'resizeID'-'priorMB'-'targetMB'-'resizeAt')
            || jsonb_build_object('status','ready','sizeMB',$3::bigint,'updatedAt',$4::float8,'lastResize',$5::jsonb), updated=$4
            WHERE id=$1 AND data->>'resizeID'=$2 RETURNING data")
            .bind(uid).bind(obj["resizeID"].as_str()).bind(if result{target}else{before}).bind(end).bind(recent)
            .fetch_one(&self.st.db).await?;
        if !result {
            return Err(Fault::conflict(failure));
        }
        Ok(public(item))
    }
    pub async fn storage_job(&self, j: &Job) -> Result<V> {
        let _lock = self.storage.lock().await;
        if j.op == "inspect_volume" {
            let row = self.st.item(&j.team, "volume", &j.sid).await?;
            if row["node"] != self.st.node {
                return Err(Fault::absent());
            }
            let shared = row["type"] == "shared";
            let (actual, used) = if row["_initialized"] == true {
                let path = self.e.volume(&j.sid, shared)?;
                let (total, free) = self.io(move |_| volume_space(&path, shared)).await?;
                (Some(total / MIB), Some(total.saturating_sub(free)))
            } else {
                (None, Some(0))
            };
            let rate: f64 = sqlx::query_scalar("SELECT volume FROM billing_prices")
                .fetch_one(&self.st.db)
                .await?;
            return Ok(
                json!({"actualMB":actual,"usedBytes":used,"sizeMB":row["sizeMB"],"lastResize":row["lastResize"],
              "minimumMB":used.map(|n|(n.div_ceil(MIB)+1).max(16)),"hourlyPerGiB":rate}),
            );
        }
        let kind = if j.op == "delete_snapshot" {
            "snapshot"
        } else {
            "volume"
        };
        let mut tx = self.st.db.begin().await?;
        let mut obj: V = sqlx::query_scalar(
            "SELECT data FROM objects WHERE id=$1 AND team=$2 AND kind=$3 FOR UPDATE",
        )
        .bind(&j.sid)
        .bind(&j.team)
        .bind(kind)
        .fetch_one(&mut *tx)
        .await?;
        if obj["node"] != self.st.node {
            return Err(Fault::absent());
        }
        if obj["status"] == "creating" || obj["status"] == "resizing" {
            return Err(Fault::conflict("资源正在创建或变配"));
        }
        // 后台筛选和获取行锁之间可能刚续期，持锁确认后才能删除。
        if j.rid == "retention"
            && obj["status"] != "deleting"
            && obj["expiresAt"].as_f64().is_some_and(|t| t > now())
        {
            return Ok(json!({}));
        }
        if j.op == "resize_volume" {
            let busy:bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions WHERE team=$1 AND state<>'deleted' AND doc->'cfg'->'mounts' @> $2::jsonb)")
                .bind(&j.team).bind(json!([{"id":j.sid,"path":"/home/user"}])).fetch_one(&mut *tx).await?;
            if busy {
                return Err(Fault::conflict("卷仍用作工作目录，请先释放实例再调整容量"));
            }
            let target = int(&j.args["sizeMB"], 0, 16, 8192)?;
            let before = obj["sizeMB"].as_i64().unwrap_or_default();
            let account: String = sqlx::query_scalar("SELECT account FROM teams WHERE id=$1")
                .bind(&j.team)
                .fetch_one(&mut *tx)
                .await?;
            if obj["status"] != "ready" {
                return Err(Fault::conflict("卷尚未就绪"));
            }
            // 多窗口读到同一个旧容量时，只允许第一个修改者提交。
            if let Some(expected) = j.args.get("expectedSizeMB")
                && expected.as_i64() != Some(before)
            {
                return Err(Fault::conflict("卷容量已变化，请刷新后重试"));
            }
            if target == before {
                return Ok(public(obj));
            }
            let limits = quota::account_lock(&mut tx, &account, target > before).await?;
            if target > before {
                let ok=sqlx::query_scalar::<_,bool>("SELECT n.mode='ready' AND p.mode='ready' AND p.checked>$3
                    AND (p.probe->>'connected')::boolean IS TRUE AND (p.accounts='[]'::jsonb OR p.accounts ? $2)
                    FROM nodes n JOIN pools p ON p.id=n.pool WHERE n.id=$1 FOR SHARE OF n,p")
                    .bind(&self.st.node).bind(&account).bind(now()-120.).fetch_one(&mut *tx).await?;
                if !ok {
                    return Err(Fault::capacity());
                }
            }
            let used:i64=sqlx::query_scalar("SELECT coalesce(sum((data->>'sizeMB')::int),0) FROM objects WHERE kind='volume' AND account=$1")
                .bind(&account).fetch_one(&mut *tx).await?;
            if (used + target - before) as f64 > quota::allowed(&limits, "volumeMB") {
                return Err(Fault::quota("volumeMB"));
            }
            obj = merge(
                obj,
                json!({"status":"resizing","priorMB":before,"targetMB":target,
                "sizeMB":before.max(target),"resizeID":id("vr"),"resizeAt":now()}),
            );
            sqlx::query("UPDATE objects SET data=$2,updated=$3 WHERE id=$1")
                .bind(&j.sid)
                .bind(&obj)
                .bind(now())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return self.settle_volume(obj).await;
        }
        let shared = obj["type"] == "shared";
        let path = if kind == "volume" {
            if !volume_references(&mut tx, &j.team, &j.sid)
                .await?
                .is_empty()
            {
                return Err(Fault::conflict("卷仍被实例、模板或快照引用"));
            }
            self.e.volume(&j.sid, shared)?
        } else {
            let busy: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE team=$1 AND state='starting'
                AND doc->'cfg'->>'source'=$2)",
            )
            .bind(&j.team)
            .bind(&j.sid)
            .fetch_one(&mut *tx)
            .await?;
            if busy {
                return Err(Fault::conflict("快照正在用于恢复"));
            }
            self.e.named(&j.sid)
        };
        sqlx::query(
            "UPDATE objects SET data=data || '{\"status\":\"deleting\"}'::jsonb WHERE id=$1",
        )
        .bind(&j.sid)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let prefix = format!("snapshots/{}", j.sid);
        self.io(move |_| {
            if kind == "volume" {
                if shared {
                    disk::juice::remove(&path)
                } else {
                    disk::xfs::remove(&path)
                }
            } else {
                remote::remove(&prefix)?;
                disk::remove(&path)
            }
        })
        .await?;
        if j.rid == "retention" {
            let mut tx = self.st.db.begin().await?;
            sqlx::query("DELETE FROM objects WHERE team=$1 AND kind=$2 AND id=$3 RETURNING id")
                .bind(&j.team)
                .bind(kind)
                .bind(&j.sid)
                .fetch_one(&mut *tx)
                .await?;
            let system = User {
                team: j.team.clone(),
                actor: "worker".into(),
                ..Default::default()
            };
            audit_tx(
                &mut tx,
                &system,
                &format!("{kind}.reclaimed"),
                &j.sid,
                "",
                &j.rid,
            )
            .await?;
            tx.commit().await?;
        } else {
            self.st.remove(&j.team, kind, &j.sid).await?;
        }
        Ok(json!({}))
    }
}
