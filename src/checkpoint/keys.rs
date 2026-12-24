//! 默认使用节点密钥环，共享恢复域由部署方单独提供密钥文件。管理命令不连数据库，也不读取 API 票据。
use super::*;
use crate::store::{node_id, run_root, scope, secret};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ffi::CString, path::PathBuf};

fn missing() -> Fault {
    Fault::new(
        503,
        "checkpoint_key",
        "检查点密钥缺失、权限错误或已损坏，请恢复原节点的密钥环",
    )
}
fn node() -> PathBuf {
    run_root().join("worker").join(node_id())
}
fn keys() -> PathBuf {
    run_root()
        .join("checkpoint-keys")
        .join(format!("{}.json", node_id()))
}
fn private(path: &Path) -> Result<()> {
    let m = path.symlink_metadata().map_err(|_| missing())?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err(missing());
    }
    Ok(())
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Ring {
    active: String,
    keys: BTreeMap<String, String>,
}
impl Ring {
    fn id(root: &str) -> String {
        format!("ck-{}", &digest(root)[..24])
    }
    fn get(&self, id: &str) -> Result<Key> {
        let root = self.keys.get(id).ok_or_else(missing)?.clone();
        Ok(Key {
            id: id.to_owned(),
            root,
        })
    }
    fn read() -> Result<Self> {
        let path = keys();
        private(path.parent().unwrap())?;
        let file = regular(&path).map_err(|_| missing())?;
        let m = file.metadata()?;
        if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 || m.nlink() != 1 {
            return Err(missing());
        }
        // 不向日志透传反序列化错误。密钥标识由独立的随机根派生，误换内容时立即失败。
        let ring: Self = serde_json::from_reader(file).map_err(|_| missing())?;
        if !ring.keys.contains_key(&ring.active)
            || ring.keys.iter().any(|(id, v)| {
                v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()) || *id != Self::id(v)
            })
        {
            return Err(missing());
        }
        Ok(ring)
    }
    fn save(&self) -> Result<()> {
        let path = keys();
        fs::create_dir_all(path.parent().unwrap())?;
        private(path.parent().unwrap())?;
        disk::atomic(&path, &json!(self))?;
        disk::atomic(&node().join(".checkpoint-v4"), &json!(true))
    }
    fn rotate(&mut self) -> Result<()> {
        let root = random(32);
        self.active = Self::id(&root);
        self.keys.insert(self.active.clone(), root);
        self.save()
    }
}

// 只允许新节点或只持有 v2/v3 制品的节点初始化。标记与密钥分开，误删文件不得生成替代密钥。
fn existing(dir: &Path) -> Result<Ring> {
    if keys().symlink_metadata().is_ok() || dir.join(".checkpoint-v4").try_exists()? {
        return Ring::read();
    }
    for path in paths(dir, false)? {
        let m = header(&path)?;
        if m["format"] != 2 && m["format"] != 3 {
            return Err(missing());
        }
    }
    Ok(Ring::default())
}
pub fn prepare_worker() -> Result<()> {
    let dir = node();
    fs::create_dir_all(&dir)?;
    private(&dir)?;
    let init = File::open(&dir)?;
    init.lock()?;
    let mut ring = existing(&dir)?;
    if ring.active.is_empty() {
        ring.rotate()?;
    } else if !dir.join(".checkpoint-v4").try_exists()? {
        disk::atomic(&dir.join(".checkpoint-v4"), &json!(true))?;
    }
    Ok(())
}
// 恢复域必须显式配置，不能从共用的登录、RPC 或存储凭证推断节点互信。
fn shared() -> Result<Option<Key>> {
    let Some(path) = std::env::var_os("OPENSANDBOX_RECOVERY_KEY_FILE") else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    if !path.is_absolute() || !crate::artifact::enabled() || crate::ack::enabled() {
        return Err(Fault::conflict(
            "共享恢复域需要绝对密钥路径和 S3 制品存储，仅支持独立 Worker",
        ));
    }
    let file = regular(&path).map_err(|_| missing())?;
    let m = file.metadata()?;
    if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 || m.len() > 66 {
        return Err(missing());
    }
    let root = io::read_to_string(file)
        .map_err(|_| missing())?
        .trim()
        .to_owned();
    if root.len() != 64 || !root.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(missing());
    }
    Ok(Some(Key {
        id: format!("rd-{}", &digest(&root)[..24]),
        root,
    }))
}
pub fn domain() -> Result<Option<String>> {
    Ok(shared()?.map(|key| key.id))
}

pub(super) fn active() -> Result<Key> {
    if let Some(key) = shared()? {
        return Ok(key);
    }
    // 独立运行的 Engine 也遵循同一初始化与防误删规则。
    if !node().join(".checkpoint-v4").try_exists()? && !keys().try_exists()? {
        prepare_worker()?;
    }
    let ring = Ring::read()?;
    ring.get(&ring.active)
}
pub(super) fn resolve(m: &V) -> Result<Key> {
    if m["format"] == 3 {
        let root =
            secret("session.key").map_err(|_| Fault::worker("旧检查点依赖原 session.key"))?;
        if root.len() < 32 {
            return Err(Fault::worker("旧检查点依赖原 session.key"));
        }
        return Ok(Key {
            id: String::new(),
            root,
        });
    }
    let id = m["keyID"].as_str().ok_or_else(invalid)?;
    if id.starts_with("rd-") {
        return shared()?.filter(|key| key.id == id).ok_or_else(missing);
    }
    Ring::read()?.get(id)
}

pub(super) fn header(path: &Path) -> Result<V> {
    if !path.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    serde_json::from_reader(regular(&path.join("manifest"))?).map_err(|_| invalid())
}
fn unfinished() -> Fault {
    Fault::conflict("节点有未完成的捕获或换密目录，请先核对并恢复原始现场")
}

// 只枚举发布目录，不递归遍历客体可写的工作盘、外部卷或归档内容。
fn paths(dir: &Path, offline: bool) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        let path = item.path();
        if name == "snapshots" {
            if !item.file_type()?.is_dir() {
                return Err(invalid());
            }
            for p in fs::read_dir(path)? {
                let entry = p?;
                if entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".rotate-")
                {
                    return Err(unfinished());
                }
                paths.push(entry.path());
            }
        } else if name.as_encoded_bytes().starts_with(b"rl-") {
            if !item.file_type()?.is_dir() {
                return Err(invalid());
            }
            for f in fs::read_dir(&path)? {
                let f = f?;
                let name = f.file_name();
                if name == "snapshot" {
                    paths.push(f.path());
                } else if offline
                    && (name == "pending"
                        || name == "captured"
                        || name.as_encoded_bytes().starts_with(b".rotate-"))
                {
                    return Err(unfinished());
                }
            }
        }
    }
    paths.sort();
    Ok(paths)
}

struct Point {
    path: PathBuf,
    manifest: V,
    memory: bool,
}
impl Point {
    fn checkpoint(&self) -> Result<Checkpoint<'_>> {
        let m = &self.manifest;
        Ok(Checkpoint {
            origin: m["sid"].as_str().ok_or_else(invalid)?,
            generation: m["generation"].as_u64().ok_or_else(invalid)?,
            image: m["image"].as_str().ok_or_else(invalid)?,
        })
    }
    fn verify(path: PathBuf) -> Result<Self> {
        let manifest = header(&path)?;
        let memory = manifest["format"] == 2 || manifest["memory"] == true;
        let p = Self {
            path,
            manifest,
            memory,
        };
        let cp = p.checkpoint()?;
        if !safe_id(cp.origin)
            || (p.path.ends_with("snapshot") && !p.path.parent().unwrap().ends_with(cp.origin))
        {
            return Err(invalid());
        }
        if p.manifest["format"] != 2 && p.path.join("memory.enc").try_exists()? != memory {
            return Err(invalid());
        }
        cp.load(&p.path, memory, None, None)?;
        Ok(p)
    }
    fn migrate(&self) -> Result<()> {
        let parent = self.path.parent().unwrap();
        let temp = tempfile::Builder::new()
            .prefix(".rotate-")
            .tempdir_in(parent)?;
        let next = temp.path().join("next");
        let cp = self.checkpoint()?;
        cp.duplicate(&self.path, &next, self.memory, self.memory)?;
        cp.load(&next, self.memory, None, None)?;
        // 原件一直可用，完成全量认证后才交换同一文件系统上的两个目录，禁止先删再改名。
        let path = |p: &Path| CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                path(&self.path).as_ptr(),
                libc::AT_FDCWD,
                path(&next).as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        } != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        File::open(parent)?.sync_all()?;
        temp.close()?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }
}

pub fn command(args: &[String]) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 || !safe_id(&scope()) || !safe_id(&node_id()) {
        return Err(Fault::denied());
    }
    let args = args.iter().map(|v| v.as_str()).collect::<Vec<_>>();
    let action = match args.as_slice() {
        [op @ ("verify" | "rotate" | "migrate")] | [op @ "retire", _] => *op,
        _ => {
            return Err(Fault::bad(
                "用法 ./opensandbox checkpoint-keys verify|rotate|migrate|retire <密钥标识>",
            ));
        }
    };
    if action != "verify" && shared()?.is_some() {
        return Err(Fault::conflict("节点换密命令不能修改共享恢复域"));
    }
    let dir = node();
    private(&dir)?;
    // 与 Worker 的整段任期互斥，包括 systemd 前台服务和手工启动的服务。
    let lease = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("node.lock"))?;
    lease
        .try_lock()
        .map_err(|_| Fault::conflict("执行节点正在运行或换密，请先停止该节点"))?;
    let init = File::open(&dir)?;
    init.lock()?;
    let mut ring = existing(&dir)?;
    let points = paths(&dir, true)?
        .into_iter()
        .map(Point::verify)
        .collect::<Result<Vec<_>>>()?;
    let mut migrated = 0;
    match args.as_slice() {
        ["rotate"] => ring.rotate()?,
        ["migrate"] => {
            if ring.active.is_empty() {
                return Err(Fault::conflict("请先执行 rotate 创建检查点密钥"));
            }
            for p in &points {
                if p.manifest["format"] != 4 || p.manifest["keyID"] != ring.active {
                    p.migrate()?;
                    migrated += 1;
                }
            }
        }
        ["retire", id] => {
            // 离线换密只遍历本地缓存，无法证明远端已无使用旧密钥的副本。
            if crate::artifact::enabled() {
                return Err(Fault::conflict("远端检查点仍可能依赖旧密钥，暂不支持撤销"));
            }
            if *id == ring.active {
                return Err(Fault::conflict("不能撤销当前写入密钥"));
            }
            if points.iter().any(|p| p.manifest["keyID"] == *id) {
                return Err(Fault::conflict("仍有检查点依赖该密钥，请先执行 migrate"));
            }
            ring.keys.remove(*id).ok_or_else(Fault::absent)?;
            ring.save()?;
        }
        _ => {}
    }
    let mut counts: BTreeMap<_, usize> = ring.keys.keys().map(|id| (id.as_str(), 0)).collect();
    let mut v2 = 0;
    let mut v3 = 0;
    for p in &points {
        let key = if action == "migrate" {
            ring.active.as_str()
        } else if p.manifest["format"] == 2 {
            v2 += 1;
            continue;
        } else if p.manifest["format"] == 3 {
            v3 += 1;
            continue;
        } else {
            p.manifest["keyID"].as_str().ok_or_else(invalid)?
        };
        *counts.get_mut(key).ok_or_else(missing)? += 1;
    }
    // 只输出非机密的版本标识和已核验的依赖数量。不得格式化密钥环或包含客户内容的清单。
    println!(
        "{}",
        json!({"node":node_id(),"action":action,"active":ring.active,"keys":counts,
        "legacyV2":v2,"legacyV3":v3,"verified":points.len(),"migrated":migrated})
    );
    Ok(())
}
