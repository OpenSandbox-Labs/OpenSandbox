use super::{Manifest, Pack, check_digest, check_scope};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Command,
};
use walkdir::WalkDir;

fn run(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("start {:?}", cmd.get_program()))?;
    ensure!(
        out.status.success(),
        "{:?} failed: {}",
        cmd.get_program(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn hash(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    io::copy(
        &mut OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?,
        &mut h,
    )?;
    Ok(hex::encode(h.finalize()))
}

// dump 为逐行、空格分隔的字节协议，独立的 "-" 表示空字段。
fn escape(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    for &b in bytes {
        if b.is_ascii_graphic() && b != b'\\' && bytes != b"-" {
            s.push(b as char);
        } else {
            write!(s, "\\x{b:02x}").unwrap();
        }
    }
    s
}

#[derive(Default)]
struct Tree {
    objects: Objects,
    bytes: u64,
    files: u64,
}

// 输入是 umoci 独占解包目录。只读取普通文件，不跟随镜像链接，也不导入
// overlay.*、capability 等 xattr。重定向只由本地内容摘要生成，小文件也可共享。
fn describe(root: &Path, mut out: impl Write) -> Result<Tree> {
    ensure!(root.symlink_metadata()?.is_dir(), "invalid image root");
    let mut tree = Tree::default();
    let mut links: HashMap<_, (String, u64)> = HashMap::new();
    for entry in WalkDir::new(root)
        .follow_root_links(false)
        .sort_by_file_name()
    {
        let entry = entry?;
        let path = entry.path();
        let m = path.symlink_metadata()?;
        let name = format!(
            "/{}",
            escape(path.strip_prefix(root)?.as_os_str().as_bytes())
        );
        let mut payload = "-".to_owned();
        let mut prefix = "";
        let size = if m.is_dir() { 0 } else { m.len() };
        if m.is_file() {
            tree.files += 1;
            tree.bytes = tree
                .bytes
                .checked_add(size)
                .context("image size overflow")?;
            if m.nlink() > 1
                && let Some((first, remaining)) = links.get_mut(&(m.dev(), m.ino()))
            {
                prefix = "@";
                payload = first.clone();
                *remaining = remaining.checked_sub(1).context("image links changed")?;
            } else {
                if m.nlink() > 1 {
                    links.insert((m.dev(), m.ino()), (name.clone(), m.nlink() - 1));
                }
                if size > 0 {
                    payload = hash(path)?;
                    tree.objects
                        .entry(payload.clone())
                        .or_insert_with(|| (path.to_owned(), size));
                }
            }
        } else if m.is_symlink() {
            payload = escape(fs::read_link(path)?.as_os_str().as_bytes());
        } else {
            ensure!(m.is_dir(), "unsupported special image file");
        }
        // 与内置镜像的可重复构建时间一致。写入 Unix 纪元会导致 Python 无法把只读文件打成 ZIP。
        writeln!(
            out,
            "{name} {size} {prefix}{:o} {} {} {} 0 946684800.0 {payload} - -",
            m.mode(),
            m.nlink(),
            m.uid(),
            m.gid()
        )?;
    }
    ensure!(
        links.values().all(|(_, remaining)| *remaining == 0),
        "hard link outside image"
    );
    out.flush()?;
    Ok(tree)
}

#[derive(Serialize, Deserialize)]
struct Index {
    pack: Pack,
    objects: Vec<String>,
}

// 发布目录仅允许 Worker 写入。文件替换、内容改写和权限变化均会改变指纹，
// 旧缓存或指纹丢失时重新校验完整摘要。使用打开的文件而不是再次按路径读取。
fn verified(dir: &Path, path: &Path, id: &str) -> Result<u64> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let stamp = |m: &fs::Metadata| {
        format!(
            "{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.len(),
            m.ctime(),
            m.ctime_nsec()
        )
    };
    let m = file.metadata()?;
    ensure!(m.is_file(), "invalid pack file");
    let key = stamp(&m);
    let cache = dir.join(format!("indexes/{id}.verified"));
    if fs::read_to_string(&cache).ok().as_ref() != Some(&key) {
        let mut h = Sha256::new();
        io::copy(&mut file, &mut h)?;
        ensure!(
            hex::encode(h.finalize()) == id && stamp(&file.metadata()?) == key,
            "corrupt local content pack"
        );
        fs::write(cache, key)?;
    }
    Ok(m.len())
}

type Objects = BTreeMap<String, (PathBuf, u64)>;
const PACK_LIMIT: u64 = 2 << 30;
pub(super) const MAX_PACKS: usize = 256;

// 摘要有序，按块向上取整并预留 EROFS 目录、inode 和超级块开销。
// 超大文件单独打包，不拆分 ComposeFS 的内容对象。
fn groups(objects: Objects, limit: u64) -> Vec<Objects> {
    let mut result = Vec::new();
    let mut batch = Objects::new();
    let mut used = 65536;
    for (id, path) in objects {
        let bytes = path.1.next_multiple_of(4096) + 512;
        if !batch.is_empty() && used + bytes > limit {
            result.push(std::mem::take(&mut batch));
            used = 65536;
        }
        batch.insert(id, path);
        used += bytes;
    }
    if !batch.is_empty() {
        result.push(batch);
    }
    result
}

fn save_index(dir: &Path, index: &Index) -> Result<()> {
    let data = serde_json::to_vec(index)?;
    let sum = hex::encode(Sha256::digest(&data));
    super::trust::atomic(&dir.join(format!("indexes/{sum}.json")), &data)
}

fn reuse(dir: &Path, scope: &str, tree: &mut Tree) -> Result<(Vec<Pack>, Vec<Objects>)> {
    let mut packs = Vec::new();
    let mut consider = |tree: &mut Tree, Index { pack, objects }: Index| -> Result<()> {
        if !objects.iter().any(|o| tree.objects.contains_key(o)) {
            return Ok(());
        }
        check_digest(&pack.id)?;
        check_digest(&pack.verity)?;
        check_digest(&pack.root)?;
        let data = dir.join(format!("packs/{}.erofs", pack.id));
        let verity = dir.join(format!("verity/{}.verity", pack.verity));
        // 索引可比本机缓存活得更久。只复用仍可完整校验并上传的包。
        if !data.try_exists()? || !verity.try_exists()? {
            return Ok(());
        }
        ensure!(
            verified(dir, &data, &pack.id)? == pack.bytes,
            "invalid pack length"
        );
        verified(dir, &verity, &pack.verity)?;
        let mut matched = Objects::new();
        let mut saved = 0;
        for obj in objects {
            if let Some(path) = tree.objects.remove(&obj) {
                saved += path.1;
                matched.insert(obj, path);
            }
        }
        packs.push((saved, pack, matched));
        Ok(())
    };
    let mut paths = fs::read_dir(dir.join("indexes"))?.collect::<io::Result<Vec<_>>>()?;
    paths.sort_by_key(|e| e.file_name());
    // 已下载的内容包不一定由本机构建，源站不分发本地索引。
    let mut missing = HashSet::new();
    if dir.join("mounts").is_dir() {
        for entry in fs::read_dir(dir.join("mounts"))? {
            let id = entry?.file_name().to_string_lossy().into_owned();
            if dir.join(format!("packs/{id}.erofs")).is_file() {
                missing.insert(id);
            }
        }
    }
    for entry in paths {
        if tree.objects.is_empty() {
            break;
        }
        let path = entry.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let bytes = fs::read(&path)?;
        ensure!(
            entry.file_name() == format!("{}.json", hex::encode(Sha256::digest(&bytes))).as_str(),
            "invalid pack index checksum"
        );
        let index: Index = serde_json::from_slice(&bytes)?;
        missing.remove(&index.pack.id);
        consider(tree, index)?;
    }

    // 只从同域签名清单和已挂载的完整内容包补索引，构建不会触发按需下载。
    let manifests = dir.join("manifests");
    if !missing.is_empty() && manifests.is_dir() {
        for entry in fs::read_dir(manifests)? {
            if missing.is_empty() || tree.objects.is_empty() {
                break;
            }
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
                continue;
            };
            let Some(manifest) = super::trust::local(dir, scope, id)? else {
                continue;
            };
            for pack in manifest.packs {
                if missing.remove(&pack.id)
                    && let Some(objects) = super::devices::mounted_objects(dir, &pack)?
                {
                    let index = Index { pack, objects };
                    save_index(dir, &index)?;
                    consider(tree, index)?;
                }
            }
        }
    }
    plan(packs, std::mem::take(&mut tree.objects))
}

fn plan(
    mut packs: Vec<(u64, Pack, Objects)>,
    mut new: Objects,
) -> Result<(Vec<Pack>, Vec<Objects>)> {
    // 大量历史增量可能超出 OverlayFS 层数。优先保留共享字节最多的层，
    // 只把装不下的零散对象合并到本次新增层，不改写历史镜像。
    packs.sort_by_key(|(saved, _, _)| std::cmp::Reverse(*saved));
    loop {
        let batches = groups(new, PACK_LIMIT);
        let required = batches.len();
        ensure!(required <= MAX_PACKS, "image exceeds OverlayFS pack limit");
        let keep = MAX_PACKS - required;
        if packs.len() <= keep {
            return Ok((
                packs.into_iter().map(|(_, pack, _)| pack).collect(),
                batches,
            ));
        }
        new = batches.into_iter().flatten().collect();
        for (_, _, matched) in packs.drain(keep..) {
            new.extend(matched);
        }
    }
}

fn pack(dir: &Path, tmp: &Path, objects: Objects) -> Result<Pack> {
    let stage = tempfile::tempdir_in(tmp)?;
    let tmp = stage.path();
    let input = tmp.join("objects");
    fs::create_dir(&input)?;
    fs::set_permissions(&input, fs::Permissions::from_mode(0o755))?;
    for (id, (src, _)) in &objects {
        let dst = input.join(id);
        // 不硬链接原文件，避免 chmod 改写输入，或把原始权限与属性带入数据层。
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(src)?;
        io::copy(&mut file, &mut File::create(&dst)?)?;
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o444))?;
        ensure!(hash(&dst)? == *id, "image content changed during packing");
    }
    let data = tmp.join("pack.erofs");
    run(Command::new("mkfs.erofs")
        .args([
            "-T",
            "0",
            "-U",
            "00000000-0000-0000-0000-000000000000",
            "--all-root",
            "-E",
            "noinline_data",
        ])
        .arg(&data)
        .arg(input))?;
    let bytes = data.metadata()?.len();
    ensure!(bytes >= 8192 && bytes % 4096 == 0, "invalid pack alignment");
    ensure!(
        bytes <= PACK_LIMIT || objects.len() == 1,
        "oversized EROFS group"
    );
    let tree = tmp.join("pack.verity");
    let report = run(Command::new("veritysetup")
        .args([
            "format",
            "--no-superblock",
            "--salt=-",
            "--hash=sha256",
            "--data-block-size=4096",
            "--hash-block-size=4096",
        ])
        .arg(&data)
        .arg(&tree))?;
    let root = report
        .lines()
        .find_map(|s| s.strip_prefix("Root hash:"))
        .context("missing verity root")?
        .trim()
        .to_owned();
    check_digest(&root)?;
    let pack = Pack {
        id: hash(&data)?,
        bytes,
        root,
        verity: hash(&tree)?,
    };
    fs::rename(data, dir.join(format!("packs/{}.erofs", pack.id)))?;
    fs::rename(tree, dir.join(format!("verity/{}.verity", pack.verity)))?;
    save_index(
        dir,
        &Index {
            pack: pack.clone(),
            objects: objects.into_keys().collect(),
        },
    )?;
    Ok(pack)
}

pub(super) fn build(dir: &Path, scope: &str, image: &str, rootfs: &Path) -> Result<Manifest> {
    check_scope(scope)?;
    check_digest(image)?;
    for folder in ["metadata", "packs", "verity", "indexes"] {
        fs::create_dir_all(dir.join(folder))?;
    }
    let tmp = tempfile::tempdir_in(dir)?;
    let dump = tmp.path().join("tree");
    let mut tree = describe(rootfs, BufWriter::new(File::create(&dump)?))?;
    let cfs = tmp.path().join("image.cfs");
    run(Command::new("mkcomposefs")
        .arg("--from-file")
        .arg(dump)
        .arg(&cfs))?;
    let metadata = hash(&cfs)?;
    let (mut packs, batches) = reuse(dir, scope, &mut tree)?;
    for batch in batches {
        packs.push(pack(dir, tmp.path(), batch)?);
    }
    packs.sort_by(|a, b| a.id.cmp(&b.id));
    fs::rename(cfs, dir.join(format!("metadata/{metadata}.cfs")))?;
    Ok(Manifest {
        version: 2,
        scope: scope.to_owned(),
        image: image.to_owned(),
        metadata,
        packs,
        logical_bytes: tree.bytes,
        files: tree.files,
    })
}

// gVisor 启动时需要 bind 的目标存在。补充层只提供空挂载点，优先级低于模板，
// 不允许为此修改已经签名的模板或在工作区之间共享任何可写路径。
fn targets(dir: &Path) -> Result<PathBuf> {
    let path = dir.join("bind-targets-v2");
    if path.is_dir() {
        return Ok(path);
    }
    let tmp = tempfile::tempdir_in(dir)?;
    for child in [
        "",
        "app",
        "deps",
        "dev",
        "dev/pts",
        "mnt",
        "mnt/live",
        "mnt/inputs",
        "etc",
        "home",
        "home/user",
    ] {
        let p = tmp.path().join(child);
        if !child.is_empty() {
            fs::create_dir(&p)?;
        }
        fs::set_permissions(p, fs::Permissions::from_mode(0o755))?;
    }
    File::create(tmp.path().join("etc/resolv.conf"))?
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    if let Err(err) = fs::rename(tmp.path(), &path)
        && !path.is_dir()
    {
        return Err(err.into());
    }
    Ok(path)
}

pub(super) fn mount(dir: &Path, manifest: &Manifest, target: &Path) -> Result<()> {
    check_digest(&manifest.metadata)?;
    let image = dir.join(format!("metadata/{}.cfs", manifest.metadata));
    ensure!(
        hash(&image)? == manifest.metadata,
        "invalid composefs metadata"
    );
    let tmp = tempfile::tempdir_in(dir)?;
    let meta = tmp.path().to_str().context("non UTF-8 cache path")?;
    ensure!(
        dir.is_absolute() && !meta.contains([',', ':', '\\', '\n']),
        "invalid overlay path"
    );
    ensure!(manifest.packs.len() <= MAX_PACKS, "too many data packs");
    let mut options = format!("ro,nosuid,nodev,metacopy=on,redirect_dir=on,lowerdir={meta}");
    for p in &manifest.packs {
        check_digest(&p.id)?;
        // 双冒号确保内容层永远不参与路径枚举；旧内核不回退到可见下层。
        options.push_str(&format!("::{}/mounts/{}", dir.display(), p.id));
    }
    let mut overlay = Command::new("mount");
    let _aliases = if options.len() >= 4096 {
        // mount(2) 旧接口的参数至多一页。仅在子进程的私有工作目录中
        // 使用短链接，内核解析后由挂载本身持有引用，宿主当前目录不变。
        let aliases = tempfile::tempdir_in(dir)?;
        std::os::unix::fs::symlink(meta, aliases.path().join("m"))?;
        options = "ro,nosuid,nodev,metacopy=on,redirect_dir=on,lowerdir=m".to_owned();
        for (i, p) in manifest.packs.iter().enumerate() {
            std::os::unix::fs::symlink(
                dir.join("mounts").join(&p.id),
                aliases.path().join(i.to_string()),
            )?;
            options.push_str(&format!("::{i}"));
        }
        ensure!(
            target.is_absolute() && options.len() < 4096,
            "invalid overlay options"
        );
        overlay.current_dir(aliases.path()).args(["-c", "-i"]);
        Some(aliases)
    } else {
        None
    };
    fs::create_dir_all(target)?;
    run(Command::new("mount")
        .args(["-t", "erofs", "-o", "ro,loop,nosuid,nodev"])
        .arg(image)
        .arg(meta))?;
    let result = (|| -> Result<String> {
        // 应用层视图只含以摘要命名的目录，不应暴露运行时的挂载点。
        if tmp.path().join("bin").symlink_metadata().is_ok()
            || tmp
                .path()
                .join(".opensandbox-channel-v1")
                .symlink_metadata()
                .is_ok()
        {
            let extra = targets(dir)?;
            let offset = options.find("::").unwrap_or(options.len());
            options.insert_str(offset, &format!(":{}", extra.display()));
        }
        run(overlay
            .args(["-t", "overlay", "-o", &options, "overlay"])
            .arg(target))
    })();
    let cleanup = run(Command::new("umount").args(["-l", meta]));
    result?;
    if let Err(err) = cleanup {
        let _ = run(Command::new("umount").arg(target));
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
