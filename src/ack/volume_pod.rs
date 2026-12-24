//! 独立卷通过 kubectl exec 的二进制管道交接。两端都只接收有完整结束标记的受限 tar。
use crate::{disk, engine::Engine, hotmount, model::*};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStringExt,
        fs::{self as unix, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};
use tar::{Archive, Builder, EntryType, Header};
use walkdir::WalkDir;

const END: &str = "opensandbox-volume-end";
fn invalid() -> Fault {
    Fault::conflict("卷包含不支持的路径、类型或不完整数据")
}
fn incomplete() -> Fault {
    Fault::new(
        503,
        "volume_stream_short",
        "卷数据流提前结束，未发布不完整副本",
    )
}
fn stream_error(err: io::Error) -> Fault {
    if err.kind() == io::ErrorKind::UnexpectedEof {
        incomplete()
    } else {
        err.into()
    }
}
fn safe(p: &Path) -> Result<()> {
    if p.as_os_str().is_empty()
        || p.as_os_str().len() > 4096
        || !p.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn pack(root: &Path, out: impl Write, limit: u64) -> Result<()> {
    let mut tar = Builder::new(out);
    let mut seen = HashMap::new();
    let mut left = limit;
    // 调用方先撤挂或冻结客体。逐个验证对象，不打开设备、套接字或 FIFO。
    for entry in WalkDir::new(root)
        .follow_links(false)
        .same_file_system(true)
        .sort_by_file_name()
    {
        let item = entry.map_err(|_| invalid())?;
        let path = item.path();
        let name = Path::new("data").join(path.strip_prefix(root).map_err(|_| invalid())?);
        let meta = path.symlink_metadata()?;
        let mut h = Header::new_gnu();
        h.set_metadata(&meta);
        h.set_size(0);
        if meta.is_dir() {
            h.set_entry_type(EntryType::Directory);
            tar.append_data(&mut h, name, io::empty())?;
        } else if meta.is_symlink() {
            let link = fs::read_link(path)?;
            safe(&link)?;
            h.set_entry_type(EntryType::Symlink);
            tar.append_link(&mut h, name, link)?;
        } else if meta.is_file() {
            if let Some(first) = seen.get(&(meta.dev(), meta.ino())) {
                h.set_entry_type(EntryType::Link);
                tar.append_link(&mut h, name, first)?;
                continue;
            }
            seen.insert((meta.dev(), meta.ino()), name.clone());
            left = left.checked_sub(meta.len()).ok_or_else(invalid)?;
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?;
            h.set_size(meta.len());
            h.set_entry_type(EntryType::Regular);
            tar.append_data(&mut h, name, file.take(meta.len()))?;
        } else {
            return Err(invalid());
        }
    }
    let mut end = Header::new_gnu();
    end.set_entry_type(EntryType::Regular);
    end.set_size(0);
    tar.append_data(&mut end, END, io::empty())?;
    tar.finish()?;
    Ok(())
}

pub(super) fn unpack(root: &Path, input: impl Read, limit: u64) -> Result<u64> {
    let mut tar = Archive::new(input);
    let mut dirs = HashSet::new();
    let mut files = HashSet::new();
    let mut used = 0_u64;
    let mut long_name = None;
    let mut long_link = None;
    let mut done = false;
    let mut entries = 0;
    // 不调用 tar.unpack。拒绝稀疏扩展、设备和 PAX 覆盖，对长文件名先限长再分配内存。
    for (index, entry) in tar.entries()?.raw(true).enumerate() {
        let mut item = entry.map_err(stream_error)?;
        if done || index > 3 * 16384 {
            return Err(invalid());
        }
        let kind = item.header().entry_type();
        if kind.is_gnu_longname() || kind.is_gnu_longlink() {
            let slot = if kind.is_gnu_longname() {
                &mut long_name
            } else {
                &mut long_link
            };
            if slot.is_some() || item.size() > 4097 {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            item.read_to_end(&mut bytes)?;
            if bytes.pop() != Some(0) {
                return Err(invalid());
            }
            *slot = Some(PathBuf::from(OsString::from_vec(bytes)));
            continue;
        }
        let name = long_name.take().unwrap_or(item.path()?.into_owned());
        let target = long_link
            .take()
            .or(item.link_name()?.map(|p| p.into_owned()));
        if name == Path::new(END) && kind.is_file() && item.size() == 0 {
            done = true;
            continue;
        }
        entries += 1;
        if entries > 16384 {
            return Err(invalid());
        }
        safe(&name)?;
        let relative = name.strip_prefix("data").map_err(|_| invalid())?;
        // 父级必须是本次按顺序新建的真实目录。软链接不进入 dirs，硬链接也只能指向已落盘的普通文件。
        if let Some(parent) = relative.parent() {
            if !dirs.contains(parent) {
                return Err(invalid());
            }
        } else if !kind.is_dir() || !dirs.is_empty() {
            return Err(invalid());
        }
        let dest = root.join(relative);
        let mode = item.header().mode()? & 0o777;
        let uid = item.header().uid()?;
        let gid = item.header().gid()?;
        if !matches!(uid, 1000 | 1001)
            || !matches!(gid, 1000 | 1001)
            || !kind.is_file() && item.size() != 0
        {
            return Err(invalid());
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let to = target.ok_or_else(invalid)?;
            safe(&to)?;
            if kind.is_symlink() {
                unix::symlink(&to, &dest)?;
                unix::lchown(&dest, Some(uid as u32), Some(gid as u32))?;
            } else {
                if !files.contains(&to) {
                    return Err(invalid());
                }
                fs::hard_link(
                    root.join(to.strip_prefix("data").map_err(|_| invalid())?),
                    dest,
                )?;
            }
            continue;
        }
        if kind.is_dir() {
            if !relative.as_os_str().is_empty() {
                fs::create_dir(&dest)?;
            }
            dirs.insert(relative.to_owned());
        } else if kind.is_file() {
            let n = item.size();
            used = used
                .checked_add(n)
                .filter(|v| *v <= limit)
                .ok_or_else(invalid)?;
            let mut f = File::options()
                .create_new(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&dest)?;
            if io::copy(&mut item, &mut f).map_err(stream_error)? != n {
                return Err(incomplete());
            }
            f.sync_all()?;
            files.insert(name);
        } else {
            return Err(invalid());
        }
        unix::chown(&dest, Some(uid as u32), Some(gid as u32))?;
        fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
    }
    if !done {
        return Err(incomplete());
    }
    // tar 的遍历器读到第一块全零头即停止。两块尾标记可能分包到达，提前关管道会让发送方
    // 在写最后 512 字节时失败，接收方却已把不完整的流判为成功。只读约定的尾块，不等远端先关 stdin。
    let mut tail = [0; 512];
    tar.into_inner()
        .read_exact(&mut tail)
        .map_err(stream_error)?;
    if tail != [0; 512] || dirs.is_empty() {
        return Err(invalid());
    }
    Ok(used)
}

// 此入口只在专属沙箱 Pod 内的管理进程启用。调用者只能给当前 Pod 中受管卷传输数据，不能传宿主路径。
pub(crate) fn stream(e: &Engine, args: &[String]) -> Result<()> {
    let [direction, sid, id, size] = args else {
        return Err(invalid());
    };
    super::validate(sid, id)?;
    if !crate::ack::inside() {
        return Err(Fault::denied());
    }
    let mb = size
        .parse::<i64>()
        .ok()
        .filter(|v| (16..=8192).contains(v))
        .ok_or_else(invalid)?;
    let root = e.volume(id);
    let path = root.join("disk");
    let cap = mb as u64 * MIB;
    match direction.as_str() {
        "receive" => {
            if disk::mounted(&path) {
                return Err(Fault::conflict("Pod 卷仍在使用"));
            }
            disk::mount(&path, mb)?;
            let result = unpack(&path, io::stdin().lock(), cap)
                .and_then(|_| disk::atomic(&root.join("owner"), &json!(sid)));
            if result.is_err() {
                disk::detach(&path)?;
            }
            result
        }
        "send" => {
            check_owner(e, sid, id)?;
            pack(&path, io::stdout().lock(), cap)
        }
        _ => Err(invalid()),
    }
}

fn check_owner(e: &Engine, sid: &str, id: &str) -> Result<()> {
    let root = e.volume(id);
    if !disk::mounted(&root.join("disk"))
        || serde_json::from_slice::<String>(&fs::read(root.join("owner"))?)? != sid
    {
        return Err(Fault::conflict("Pod 中缺少原存储卷"));
    }
    Ok(())
}

// 仅对已停写的 tmpfs 记录目录树身份。大小不变的覆盖也会更新 inode 的 ctime，读取文件的 atime 不参与。
fn source_stamp(root: &Path) -> Result<String> {
    let mut sum = Sha256::new();
    for (index, entry) in WalkDir::new(root)
        .follow_links(false)
        .same_file_system(true)
        .sort_by_file_name()
        .into_iter()
        .enumerate()
    {
        if index >= 16384 {
            return Err(invalid());
        }
        let entry = entry.map_err(|_| invalid())?;
        let meta = entry.path().symlink_metadata()?;
        sum.update(entry.file_name().as_encoded_bytes());
        sum.update([0]);
        sum.update(meta.dev().to_le_bytes());
        sum.update(meta.ino().to_le_bytes());
        sum.update(meta.ctime().to_le_bytes());
        sum.update(meta.ctime_nsec().to_le_bytes());
    }
    Ok(hex::encode(sum.finalize()))
}

pub(super) fn pod(e: &Engine, sid: &str, req: &V) -> Result<V> {
    let m: Mount = serde_json::from_value(req["mount"].clone())?;
    super::validate(sid, &m.id)?;
    let root = e.volume(&m.id);
    if req["action"] == "drop" && !disk::mounted(&root.join("disk")) {
        return Ok(json!({}));
    }
    check_owner(e, sid, &m.id)?;
    match req["action"].as_str() {
        Some("usage") => {
            let disk = root.join("disk");
            let (total, free) = disk::space(&disk)?;
            if req["source"] == true {
                // 只有客体已退出、已冻结或动态挂载已撤下时才能重读。
                let stopped = e.bundle(sid).join("captured").is_dir()
                    || (m.path.starts_with("/mnt/live/") && !hotmount::bound(e, sid, &m)?)
                    || e.is_paused(sid)?;
                if !stopped {
                    return Err(Fault::conflict("执行实例仍可写入该卷"));
                }
                return Ok(json!([total / MIB, total - free, source_stamp(&disk)?]));
            }
            return Ok(json!([total / MIB, total - free]));
        }
        Some("resize") => {
            // 新通道接管时旧命令仍可能执行。串行化实际挂载和状态读回，禁止用旧读数释放容量。
            let guard = File::open(&root)?;
            guard.try_lock().map_err(|_| Fault::busy())?;
            let before = int(&req["before"], 0, 16, 8192)?;
            let target = int(&req["target"], 0, 16, 8192)?;
            let path = root.join("disk");
            let (total, free) = disk::space(&path)?;
            if m.read_only {
                return Err(Fault::denied());
            }
            if req["apply"] != true
                || total != before as u64 * MIB
                || target < before && total - free + MIB > target as u64 * MIB
                || m.path.starts_with("/mnt/live/") && !hotmount::bound(e, sid, &m)?
                || e.is_paused(sid)?
            {
                return Ok(json!(total / MIB));
            }
            // 只调整独立 tmpfs 的块数。写入与调容并发时由内核原子检查最终用量，再以真实容量结算。
            let remount = disk::remount(&path, target);
            let (actual, _) = disk::space(&path)?;
            if actual != total && actual != target as u64 * MIB {
                remount?;
                return Err(Fault::worker("执行 Pod 仍未确认卷容量"));
            }
            return Ok(json!(actual / MIB));
        }
        Some("bind") => {
            if !hotmount::bound(e, sid, &m)? {
                hotmount::bind(e, sid, &m)?;
            }
        }
        Some("unbind") => {
            if hotmount::bound(e, sid, &m)? {
                hotmount::unbind(e, sid, &m)?;
            }
        }
        Some("drop") => {
            // 卸载源目录并不使传播到客体的绑定失效。先确认挂载已撤下，才能释放写者占用。
            if hotmount::bound(e, sid, &m)? {
                return Err(Fault::conflict("卷仍挂在实例中，请重试确认"));
            }
            disk::detach(&root.join("disk"))?;
            fs::remove_file(root.join("owner"))?;
        }
        _ => return Err(invalid()),
    }
    Ok(json!({}))
}
