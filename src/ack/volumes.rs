//! 控制器负责独立卷的版本，Pod 只持有一次运行期间的工作副本。无法完成交接时保留原引用和数据。
#[path = "volume_pod.rs"]
mod volume_pod;
use crate::{disk, engine::Engine, model::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    fs::{self, File},
    io,
    process::Stdio,
};
pub(crate) use volume_pod::stream;

#[derive(Serialize, Deserialize)]
struct Lease {
    mount: Mount,
    size: u64,
    #[serde(default)]
    returned: bool,
    #[serde(default)]
    resizing: bool,
}

fn validate(sid: &str, id: &str) -> Result<()> {
    if !sid.starts_with("rl-") || !safe_id(sid) || !id.starts_with("vol-") || !safe_id(id) {
        return Err(Fault::bad("实例或存储卷标识无效"));
    }
    Ok(())
}

fn lock(e: &Engine) -> Result<File> {
    let lock = File::options()
        .create(true)
        .append(true)
        .open(e.root.join("volume-claims.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn leases(e: &Engine, sid: &str) -> Result<Vec<Lease>> {
    match fs::read(e.bundle(sid).join("ack-volumes")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(err) => Err(err.into()),
    }
}

// 新一代 Pod 不得覆盖上一代尚未交接完的数据。调用方持有实例锁，必须先检查再创建 Pod。
pub(super) fn ensure_idle(e: &Engine, sid: &str) -> Result<()> {
    if !leases(e, sid)?.is_empty() {
        return Err(Fault::conflict("上一代实例仍有卷未回传，请先完成交接"));
    }
    Ok(())
}

fn holders(e: &Engine, id: &str) -> Result<Vec<(String, Lease)>> {
    let mut active = Vec::new();
    for dir in fs::read_dir(&e.root)? {
        let dir = dir?;
        let other = dir.file_name();
        let Some(other) = other.to_str().filter(|s| s.starts_with("rl-")) else {
            continue;
        };
        if let Some(l) = leases(e, other)?.into_iter().find(|l| l.mount.id == id) {
            active.push((other.to_owned(), l));
        }
    }
    Ok(active)
}

pub(crate) fn occupied(e: &Engine, id: &str) -> Result<bool> {
    let _lock = lock(e)?;
    Ok(!holders(e, id)?.is_empty())
}

fn in_use() -> Fault {
    Fault::new(
        409,
        "volume_in_use",
        "仅支持运行中且独占写入的卷在线调容，请先确认挂载和实例状态",
    )
}

// 调用方持有实例锁和存储锁。只有数据库中的写者、磁盘占用记录和已交付 Pod 三者一致才受理。
pub(crate) fn writer(e: &Engine, s: &Session, id: &str, before: i64) -> Result<V> {
    let _lock = lock(e)?;
    let owners = holders(e, id)?;
    let [(sid, l)] = owners.as_slice() else {
        return Err(in_use());
    };
    if *sid != s.id
        || l.returned
        || l.resizing
        || l.mount.read_only
        || l.size != before as u64
        || s.state != "running"
        || s.cfg.trial
        || s.light_sleep
        || s.inflight
        || s.resizing.is_some()
        || s.deadline <= now()
        || !s.cfg.mounts.iter().any(|m| {
            m.id == id && !m.read_only && m.path == l.mount.path && m.sub_path == l.mount.sub_path
        })
    {
        return Err(in_use());
    }
    let dir = e.bundle(sid);
    let uid = fs::read_to_string(dir.join("pod.uid")).map_err(|_| in_use())?;
    if uid.is_empty() || fs::read_to_string(dir.join("active")).ok().as_ref() != Some(&uid) {
        return Err(in_use());
    }
    Ok(json!({"sid":sid,"uid":uid}))
}

pub(crate) fn resize(
    e: &Engine,
    id: &str,
    owner: &V,
    before: i64,
    target: i64,
    initial: bool,
) -> Result<bool> {
    let sid = owner["sid"].as_str().ok_or_else(in_use)?;
    validate(sid, id)?;
    if !super::enabled() {
        return Err(in_use());
    }
    // 只有集群确认原 Pod 已消失才能回到最后一次交接的副本。连接故障或代次不符须保留意图。
    let uid = e.bundle(sid).join("pod.uid");
    if uid.try_exists()? && fs::read_to_string(&uid)? != owner["uid"] {
        return Err(in_use());
    }
    if super::gone(e, sid)? {
        if leases(e, sid)?.iter().any(|l| l.mount.id == id) {
            release(e, sid, id)?;
        }
        return Ok(false);
    }
    // 断线后原进程可能已执行了 remount。对账只核对同一代 Pod 的真实容量，禁止重复猜测写入。
    let path = e.bundle(sid).join("ack-volumes");
    let (m, apply) = {
        let _lock = lock(e)?;
        let mut items = leases(e, sid)?;
        let l = items
            .iter_mut()
            .find(|v| v.mount.id == id && !v.mount.read_only && !v.returned)
            .ok_or_else(in_use)?;
        let apply = initial && !l.resizing && l.size == before as u64 && super::populated(sid);
        let m = l.mount.clone();
        l.resizing = true;
        disk::atomic(&path, &json!(items))?;
        (m, apply)
    };
    let request = json!({"op":"volume","action":"resize","mount":m,"before":before,"target":target,"apply":apply});
    let actual = match super::call(sid, &request) {
        Ok(v) => v.as_i64(),
        // 旧执行镜像不支持在线调容。命令明确拒绝后只回读旧接口，不把占用永久卡在变配中。
        Err(err) if err.code == 409 => {
            super::call(sid, &json!({"op":"volume","action":"usage","mount":m}))?[0].as_i64()
        }
        Err(err) => return Err(err),
    };
    let size = actual
        .filter(|v| *v == before || *v == target)
        .ok_or_else(|| Fault::worker("卷实际容量未确认，等待对账"))?;
    let _lock = lock(e)?;
    let mut items = leases(e, sid)?;
    let l = items
        .iter_mut()
        .find(|v| v.mount.id == id && v.resizing)
        .ok_or_else(in_use)?;
    l.size = size as u64;
    l.resizing = false;
    disk::atomic(&path, &json!(items))?;
    Ok(size == target)
}

fn usage(sid: &str, l: &Lease, source: bool) -> Result<(u64, u64, Option<String>)> {
    let value = super::call(
        sid,
        &json!({"op":"volume","action":"usage","mount":l.mount,"source":source}),
    )?;
    let used = value[1].as_u64().ok_or_else(super::offline)?;
    if value[0].as_u64() != Some(l.size) || used > l.size * MIB {
        return Err(Fault::conflict("执行 Pod 实际卷容量不匹配"));
    }
    Ok((l.size, used, value[2].as_str().map(str::to_owned)))
}

// 正在写入时控制器上的副本停留在交接前，容量与用量应从 Pod 的实际挂载读取。
pub(crate) fn inspect(e: &Engine, id: &str) -> Result<Option<(u64, u64)>> {
    let holders = {
        let _lock = lock(e)?;
        holders(e, id)?
    };
    holders
        .iter()
        .find(|(_, l)| !l.returned)
        .map(|(sid, l)| usage(sid, l, false).map(|(mb, used, _)| (mb, used)))
        .transpose()
}

fn claim(e: &Engine, sid: &str, m: &Mount) -> Result<Lease> {
    validate(sid, &m.id)?;
    // 同一执行节点的工作目录保存占用者，控制器重启不能丢失写者。独立副本不提供实时共享写入。
    let _lock = lock(e)?;
    if holders(e, &m.id)?
        .iter()
        .any(|(other, v)| other == sid || !v.mount.read_only || !m.read_only)
    {
        return Err(Fault::new(
            409,
            "volume_in_use",
            "另一实例仍占用该卷，请先撤挂或完成暂停",
        ));
    }
    let path = e.volume(&m.id).join("disk");
    if !disk::mounted(&path) {
        return Err(Fault::conflict("卷数据未加载"));
    }
    let mut records = leases(e, sid)?;
    records.push(Lease {
        mount: m.clone(),
        size: disk::space(&path)?.0 / MIB,
        returned: false,
        resizing: false,
    });
    fs::create_dir_all(e.bundle(sid))?;
    disk::atomic(&e.bundle(sid).join("ack-volumes"), &json!(records))?;
    Ok(records.pop().unwrap())
}

fn release(e: &Engine, sid: &str, id: &str) -> Result<()> {
    let _lock = lock(e)?;
    let mut records = leases(e, sid)?;
    records.retain(|l| l.mount.id != id);
    let path = e.bundle(sid).join("ack-volumes");
    if records.is_empty() {
        fs::remove_file(path)?;
    } else {
        disk::atomic(&path, &json!(records))?;
    }
    Ok(())
}

// 仅供未交付就已中止的 Pod 清理预占。已运行的实例必须在释放前完成 flush。
pub(super) fn discard(e: &Engine, sid: &str) -> Result<()> {
    let _lock = lock(e)?;
    let file = e.bundle(sid).join("ack-volumes");
    if file.try_exists()? {
        fs::remove_file(file)?;
    }
    Ok(())
}

fn transfer(sid: &str, direction: &str, l: &Lease) -> Result<std::process::Child> {
    validate(sid, &l.mount.id)?;
    if !(16..=8192).contains(&l.size) {
        return Err(Fault::conflict("存储卷容量不匹配"));
    }
    let mut cmd = super::transfer(sid, direction == "receive");
    cmd.args([
        "/opensandbox/opensandbox",
        "pod-volume",
        direction,
        sid,
        &l.mount.id,
        &l.size.to_string(),
    ]);
    // kubectl 诊断可能带有节点路径或身份信息，不能返回给业务调用方。
    cmd.stdin(if direction == "receive" {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(if direction == "send" {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    Ok(cmd.stderr(Stdio::null()).spawn()?)
}

fn stage(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    let l = claim(e, sid, m)?;
    let result = (|| {
        let mut child = transfer(sid, "receive", &l)?;
        let packed = volume_pod::pack(
            &e.volume(&m.id).join("disk"),
            child.stdin.take().unwrap(),
            l.size * MIB,
        );
        let status = child.wait()?;
        packed?;
        if !status.success() {
            return Err(Fault::worker("存储卷未送达 Pod"));
        }
        Ok(())
    })();
    if result.is_err() {
        release(e, sid, &m.id)?;
    }
    result
}

pub(super) fn prepare(e: &Engine, s: &Session) -> Result<()> {
    for m in &s.cfg.mounts {
        if let Err(err) = stage(e, &s.id, m) {
            discard(e, &s.id)?;
            return Err(err);
        }
    }
    Ok(())
}

fn receive(e: &Engine, sid: &str, l: &Lease) -> Result<tempfile::TempDir> {
    let temp = tempfile::tempdir_in(e.volume(&l.mount.id))?;
    let mut child = transfer(sid, "send", l)?;
    let result = volume_pod::unpack(temp.path(), child.stdout.take().unwrap(), l.size * MIB);
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(Fault::worker("Pod 未完成存储卷回传"));
    }
    Ok(temp)
}

fn store(e: &Engine, sid: &str, l: &Lease) -> Result<()> {
    // 未确认容量时回传可能按旧上限截断。原 Pod 保留到对账核实容量后才交接。
    if l.resizing {
        return Err(in_use());
    }
    if l.mount.read_only || l.returned {
        return Ok(());
    }
    validate(sid, &l.mount.id)?;
    let root = e.volume(&l.mount.id);
    let source = usage(sid, l, true)?;
    let (_, bytes, ref stamp) = source;
    let temp = match receive(e, sid, l) {
        Err(err)
            if err.reason == "volume_stream_short"
                && stamp.is_some()
                && !super::gone(e, sid)?
                && usage(sid, l, true)? == source =>
        {
            // 只为确认提前结束的传输重读一次。原 Pod、停写状态和目录树必须一致，绝不续写半份目录。
            tracing::warn!(sid, volume = l.mount.id, "卷流提前结束，从原 Pod 重新读取");
            receive(e, sid, l)?
        }
        result => result?,
    };
    // 入站数据从未覆盖旧副本。仅在完整校验和发送方确认后，复用节点原有 saved/prior 恢复顺序。
    let saved = root.join("saved");
    let prior = root.join("prior");
    if saved.is_dir() {
        disk::remove(&prior)?;
        fs::rename(&saved, &prior)?;
    }
    fs::rename(temp.path(), &saved)?;
    disk::atomic(&root.join("usedBytes"), &json!(bytes))?;
    disk::detach(&root.join("disk"))?;
    let dirty = root.join("dirty");
    if dirty.try_exists()? {
        fs::remove_file(dirty)?;
    }
    disk::remove(&prior)?;
    Ok(())
}

pub(super) fn flush(e: &Engine, sid: &str) -> Result<()> {
    // 仅在进程已经冻结或检查点成功后调用。失败时保留写者占用，防止另一 Pod 打开旧版本。
    for l in leases(e, sid)? {
        store(e, sid, &l)?;
        release(e, sid, &l.mount.id)?;
    }
    Ok(())
}

fn action(sid: &str, m: &Mount, op: &str) -> Result<()> {
    super::call(sid, &json!({"op":"volume","action":op,"mount":m}))?;
    Ok(())
}
pub(super) fn bind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    if let Some(l) = leases(e, sid)?.into_iter().find(|l| l.mount.id == m.id) {
        if l.returned
            || l.mount.path != m.path
            || l.mount.sub_path != m.sub_path
            || l.mount.read_only != m.read_only
        {
            return Err(Fault::conflict("上一次挂载配置或回传尚未确认"));
        }
        return action(sid, m, "bind");
    }
    stage(e, sid, m)?;
    if let Err(err) = action(sid, m, "bind") {
        // 未收到确认时先让 Pod 证明挂载已撤下，否则不能交还写权限。
        action(sid, m, "drop")?;
        release(e, sid, &m.id)?;
        return Err(err);
    }
    Ok(())
}

pub(super) fn unbind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    let lease = leases(e, sid)?
        .into_iter()
        .find(|l| l.mount.id == m.id && l.mount.path == m.path)
        .ok_or_else(|| Fault::conflict("原 Pod 卷引用不可用"))?;
    if lease.resizing {
        return Err(in_use());
    }
    if !lease.returned {
        action(sid, m, "unbind")?;
        if let Err(err) = store(e, sid, &lease) {
            // 回传中断保留原 Pod 工作副本。恢复原挂载后，调用者可继续工作或稍后重新撤挂。
            action(sid, m, "bind")?;
            return Err(err);
        }
        // 删除 Pod 临时副本后响应可能丢失。持久化已回传记录，重试只确认清理，不重复覆盖。
        let _lock = lock(e)?;
        let mut records = leases(e, sid)?;
        if let Some(item) = records.iter_mut().find(|l| l.mount.id == m.id) {
            item.returned = true;
        }
        disk::atomic(&e.bundle(sid).join("ack-volumes"), &json!(records))?;
    }
    action(sid, m, "drop")?;
    release(e, sid, &m.id)
}

pub(super) fn pod(e: &Engine, sid: &str, req: &V) -> Result<V> {
    volume_pod::pod(e, sid, req)
}
