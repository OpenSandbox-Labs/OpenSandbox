//! 同一工作区的已有卷可在运行期间追加或撤挂。实例锁保护配置，存储锁阻止并发回写和删除卷。
use crate::{
    catalog, disk,
    engine::Engine,
    gateway::Call,
    key_scope::Action::{Files, Lifecycle},
    model::*,
    store::{Store, audit_tx},
    worker::{Job, Worker},
};
use serde_json::{Value as V, json};
use std::{
    ffi::CString,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

fn mount(args: &[&str], source: Option<&Path>, target: &Path) -> Result<()> {
    let mut cmd = Command::new("/usr/bin/mount");
    cmd.args(args).arg("--");
    if let Some(source) = source {
        cmd.arg(source);
    }
    if !cmd.arg(target).output()?.status.success() {
        return Err(Fault::worker("执行节点无法发布卷挂载"));
    }
    Ok(())
}

pub fn prepare(e: &Engine, sid: &str) -> Result<PathBuf> {
    let root = e.bundle(sid).join("hot");
    fs::create_dir(&root)?;
    // 只为该实例创建一个独立传播组。默认的私有 Pod 挂载不会把后续变更传给 gofer，
    // 不能因此把宿主的根挂载改为共享，也不能让普通客体在挂载缺失时写进占位目录。
    mount(
        &[
            "-t",
            "tmpfs",
            "-o",
            "size=1m,nr_inodes=16,mode=0755,uid=0,gid=0,nosuid,nodev",
        ],
        Some(Path::new("opensandbox-live")),
        &root,
    )?;
    mount(&["--make-private"], None, &root)?;
    mount(&["--make-shared"], None, &root)?;
    Ok(root)
}

fn endpoint(e: &Engine, sid: &str, m: &Mount) -> Result<PathBuf> {
    let name = m
        .path
        .strip_prefix("/mnt/live/")
        .filter(|n| safe_id(n))
        .ok_or_else(|| Fault::bad("仅能操作 /mnt/live 下的单级挂载"))?;
    if !safe_id(&m.id) || !safe_id(sid) {
        return Err(Fault::bad("无效的卷或实例标识"));
    }
    let root = e.bundle(sid).join("hot");
    if !disk::mounted(&root) {
        return Err(Fault::conflict("该实例尚未启用动态挂载，请重新创建实例"));
    }
    Ok(root.join(name))
}

fn release(target: &Path) -> Result<()> {
    // 只允许普通卸载。使用 lazy/force 会让已有文件描述符继续访问已撤下的卷。
    if disk::mounted(target) {
        let name = CString::new(target.as_os_str().as_encoded_bytes())
            .map_err(|_| Fault::bad("挂载路径错误"))?;
        if unsafe { libc::umount2(name.as_ptr(), libc::UMOUNT_NOFOLLOW) } != 0 {
            return Err(
                if io::Error::last_os_error().kind() == io::ErrorKind::ResourceBusy {
                    Fault::new(
                        409,
                        "volume_busy",
                        "存储卷正在使用，请先关闭文件和占用目录的进程",
                    )
                } else {
                    Fault::worker("卷卸载失败")
                },
            );
        }
    }
    // 锚点必须为空。不递归删除，避免一次清理误删共享数据。
    fs::remove_dir(target)?;
    Ok(())
}

pub fn bind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    let target = endpoint(e, sid, m)?;
    let source = e.volume(&m.id).join("disk");
    if !disk::mounted(&source) {
        return Err(Fault::conflict("源卷尚未挂载"));
    }
    if fs::symlink_metadata(&target).is_ok() {
        return Err(Fault::conflict("挂载目标已被占用"));
    }
    // 先在客体看不到的地方固定子目录和只读权限。直接对已传播的挂载 remount
    // 只能改变本命名空间，gofer 仍然可能持有可写副本。
    let stage = e.bundle(sid).join("hot-pending");
    if fs::symlink_metadata(&stage).is_ok() {
        return Err(Fault::conflict("上一次挂载尚未完成"));
    }
    if m.sub_path.is_empty() {
        fs::create_dir(&stage)?;
    }
    let result = (|| {
        if m.sub_path.is_empty() {
            mount(&["--bind"], Some(&source), &stage)?;
        } else {
            disk::bind_subdir(&source, &m.sub_path, &stage)?;
        }
        if m.read_only {
            mount(&["-o", "remount,bind,ro,nosuid,nodev"], None, &stage)?;
        }
        fs::create_dir(&target).map_err(|_| Fault::conflict("挂载目标已被占用"))?;
        if let Err(err) = mount(&["--bind"], Some(&stage), &target) {
            fs::remove_dir(&target)?;
            return Err(err);
        }
        Ok(())
    })();
    if stage.try_exists()? {
        release(&stage)?;
    }
    result
}

// ACK 管理连接丢失应答后需核对同一卷的真实挂载，不能据此释放仍可写的 Pod 副本。
pub(crate) fn bound(e: &Engine, sid: &str, m: &Mount) -> Result<bool> {
    let target = endpoint(e, sid, m)?;
    let source = e.volume(&m.id).join("disk");
    if !disk::mounted(&target) {
        return Ok(false);
    }
    if !disk::mounted(&source) || target.metadata()?.dev() != source.metadata()?.dev() {
        return Err(Fault::conflict("挂载与原卷不一致，请核对实例状态"));
    }
    Ok(true)
}

pub fn unbind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    if !bound(e, sid, m)? {
        return Err(Fault::conflict("卷挂载不存在"));
    }
    release(&endpoint(e, sid, m)?)
}

// 实例退出后，gofer 可能仍短暂持有挂载引用。仅退出清理重试，在线撤卷仍立即拒绝占用。
// 超过约一秒仍返回原错误，由回收任务接管，绝不强制卸载或提前归还配额。
fn release_after_stop(target: &Path) -> Result<()> {
    for delay in [10, 20, 40, 80, 160, 320, 400] {
        match release(target) {
            Err(err) if err.reason == "volume_busy" => {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    release(target)
}

pub fn detach(e: &Engine, sid: &str) -> Result<()> {
    let root = e.bundle(sid).join("hot");
    let stage = e.bundle(sid).join("hot-pending");
    if stage.try_exists()? {
        release_after_stop(&stage)?;
    }
    if root.try_exists()? {
        if disk::mounted(&root) {
            for entry in fs::read_dir(&root)? {
                release_after_stop(&entry?.path())?;
            }
        }
        release_after_stop(&root)?;
    }
    Ok(())
}

fn unsupported_backend() -> Fault {
    Fault::new(
        400,
        "unsupported_volume_backend",
        "只支持引用工作区受管卷，未配置外部云存储挂载后端",
    )
}

pub(crate) fn check_volume(body: &V) -> Result<()> {
    if body.get("type").is_some_and(|kind| kind != "local")
        || body.as_object().unwrap().keys().any(|k| {
            !matches!(
                k.as_str(),
                "name" | "sizeMB" | "readOnly" | "poolID" | "type"
            )
        })
    {
        return Err(unsupported_backend());
    }
    Ok(())
}

// 未接入云存储驱动时，不能静默忽略直挂配置并返回一个看似已挂载的实例。
pub(crate) fn check_create(body: &V) -> Result<()> {
    if ["inlineVolumeMounts", "fcVolumeMounts", "mountConfig"]
        .iter()
        .any(|key| body.get(*key).is_some())
        || body["metadata"]
            .as_object()
            .is_some_and(|meta| meta.keys().any(|k| k.starts_with("fc.sandbox.storage.")))
        || body["volumeMounts"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item.as_object().is_some_and(|obj| {
                    obj.keys()
                        .any(|k| !matches!(k.as_str(), "name" | "path" | "readOnly" | "subPath"))
                })
            })
        })
    {
        return Err(unsupported_backend());
    }
    Ok(())
}

fn authorize(c: &Call) -> Result<()> {
    // 绑定单模板或单沙箱的凭据没有权力从工作区引入其它数据。
    let u = &c.user;
    if u.admin()
        || u.access == "viewer"
        || !u.allows(Files)
        || !u.allows(Lifecycle)
        || u.resource_scope() != (None, None)
    {
        return Err(Fault::denied());
    }
    Ok(())
}

pub async fn append_named(c: &Call, sid: &str) -> Result<()> {
    authorize(c)?;
    let body = c.body()?;
    check_create(&body)?;
    let raw = &body["namedVolumeMounts"];
    let items = raw
        .as_array()
        .filter(|items| (1..=5).contains(&items.len()))
        .ok_or_else(|| Fault::bad("namedVolumeMounts 需包含 1 至 5 个挂载"))?;
    if body.as_object().unwrap().len() != 1
        || items.iter().any(|m| {
            !m.as_object()
                .is_some_and(|o| o.len() == 2 && o.contains_key("name") && o.contains_key("path"))
        })
    {
        return Err(Fault::bad("只接受 namedVolumeMounts 中的 name 和 path"));
    }
    let mounts = catalog::resolve_mounts(&c.st, &c.user, raw, true).await?;
    // 通用解析也支持 ID，此协议只接受同一工作区的名称，按解析后的 ID 核对。
    for (m, item) in mounts.iter().zip(items) {
        let volume = c.st.item(&c.user.team, "volume", &m.id).await?;
        if volume["name"] != item["name"] || volume["id"] != m.id {
            return Err(Fault::absent());
        }
    }
    c.job(
        sid,
        "hotmount",
        json!({"named":mounts,"actor":c.user.actor}),
    )
    .route(&c.st)
    .await?;
    Ok(())
}

pub async fn attach(c: &Call, sid: &str) -> Result<V> {
    authorize(c)?;
    let u = &c.user;
    let body = c.body()?;
    if body.as_object().unwrap().keys().any(|k| {
        !matches!(
            k.as_str(),
            "name" | "path" | "subPath" | "readOnly" | "action" | "expectedRevision"
        )
    }) {
        return Err(Fault::bad("不支持的挂载参数"));
    }
    let remove = match body.get("action") {
        None => false,
        Some(a) if a == "attach" => false,
        Some(a) if a == "detach" => true,
        _ => return Err(Fault::bad("action 必须为 attach 或 detach")),
    };
    if body
        .get("expectedRevision")
        .is_some_and(|v| v.as_i64().is_none())
    {
        return Err(Fault::bad("资源版本必须为整数"));
    }
    let revision = &body["expectedRevision"];
    let mounts = catalog::resolve_mounts(&c.st, u, &json!([body]), true).await?;
    c.job(
        sid,
        "hotmount",
        json!({"mount":mounts[0],"remove":remove,"revision":revision,"actor":u.actor}),
    )
    .route(&c.st)
    .await
}

impl Worker {
    pub(crate) async fn hotmount(&self, s: &mut Session, j: &Job) -> Result<V> {
        if s.state != "running" || s.light_sleep || s.inflight || s.cfg.trial || s.deadline <= now()
        {
            return Err(Fault::conflict("仅能修改运行中且可操作的实例"));
        }
        if let Some(named) = j.args.get("named") {
            let mounts: Vec<Mount> = serde_json::from_value(named.clone())?;
            // 保持同一实例锁，先校验整批冲突。外部挂载逐卷提交，出错时保留已发布卷的真实引用。
            if mounts.len() + s.cfg.mounts.len() > 5
                || mounts.iter().any(|m| {
                    s.cfg
                        .mounts
                        .iter()
                        .any(|a| a.path == m.path || a.id == m.id || a.path == "/mnt/live")
                })
            {
                return Err(Fault::bad("卷或目录已挂载，或挂载总数超过 5"));
            }
            for m in mounts {
                self.change_mount(s, j, m).await?;
            }
            return Ok(V::Null);
        }
        let m = serde_json::from_value(j.args["mount"].clone())?;
        self.change_mount(s, j, m).await
    }

    async fn change_mount(&self, s: &mut Session, j: &Job, mut m: Mount) -> Result<V> {
        let remove = j.args["remove"] == true;
        let current = s
            .cfg
            .mounts
            .iter()
            .find(|a| a.path == m.path || a.id == m.id || a.path == "/mnt/live");
        let changed = match current {
            Some(a) if a.id != m.id || a.path != m.path => {
                return Err(Fault::conflict("挂载路径或卷已被占用"));
            }
            Some(a) if remove => {
                m = a.clone();
                true
            }
            Some(a) if a.sub_path == m.sub_path && a.read_only == m.read_only => false,
            Some(_) => return Err(Fault::conflict("当前挂载配置不同，请先撤挂")),
            None => !remove,
        };
        if changed {
            if j.args["revision"].as_i64().is_some_and(|r| r != s.revision) {
                return Err(Fault::conflict("实例状态已变化，请刷新后重试"));
            }
            let _storage = self.storage.lock().await;
            if remove {
                s.cfg.mounts.retain(|a| a.id != m.id);
            } else {
                if s.cfg.mounts.len() >= 5 {
                    return Err(Fault::conflict("每个实例最多挂载 5 个卷"));
                }
                self.load_volumes(s, std::slice::from_ref(&m), false)
                    .await?;
                s.cfg.mounts.push(m.clone());
            }
            let mut tx = self.st.db.begin().await?;
            // 先按原始卷 ID 加锁并检查权限，再预写引用与事件。物理发布失败时整笔回滚。
            let row: V = sqlx::query_scalar(
                "SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='volume' FOR SHARE",
            )
            .bind(&s.team)
            .bind(&m.id)
            .fetch_one(&mut *tx)
            .await?;
            if !remove {
                catalog::check_mount_access(&row)?;
            }
            if row["node"] != self.st.node
                || !remove && (row["status"] != "ready" || row["readOnly"] == true && !m.read_only)
            {
                return Err(Fault::conflict("存储卷状态或权限已变化"));
            }
            let action = if remove {
                "volume_detach"
            } else {
                "volume_attach"
            };
            Store::transition(&mut tx, s, "running", action, &j.rid, 0).await?;
            let actor = User {
                team: s.team.clone(),
                actor: j.args["actor"].as_str().unwrap_or_default().into(),
                ..Default::default()
            };
            audit_tx(&mut tx, &actor, action, &s.id, &m.id, &j.rid).await?;
            let id = s.id.clone();
            let spec = m.clone();
            self.io(move |e| match (crate::ack::enabled(), remove) {
                (true, true) => crate::ack::unbind(&e, &id, &spec),
                (true, false) => crate::ack::bind(&e, &id, &spec),
                (false, true) => unbind(&e, &id, &spec),
                (false, false) => bind(&e, &id, &spec),
            })
            .await?;
            tx.commit().await?;
        }
        Ok(json!({"changed":changed,"mount":m,"revision":s.revision,"volumeMounts":s.cfg.mounts}))
    }
}
