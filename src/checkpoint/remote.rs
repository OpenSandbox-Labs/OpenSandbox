//! 数据库记录每个密封文件的摘要。本地缓存丢失时只读取该版本，不能回退到其他代。
mod fork;
use super::*;
use crate::artifact;
use std::sync::OnceLock;

const PARTS: [&str; 3] = ["work.enc", "memory.enc", "manifest"];

pub fn prefix(s: &Session) -> String {
    format!("checkpoints/{}/{}", s.id, s.generation)
}

pub fn upload(prefix: &str, dir: &Path, memory: bool) -> Result<V> {
    if !artifact::enabled() {
        return Ok(V::Null);
    }
    let mut hashes = json!({});
    let manifest = keys::header(dir)?;
    let incremental =
        manifest["format"] == 4 && std::env::var("OPENSANDBOX_INCREMENTAL").as_deref() == Ok("1");
    let put = |part: &str| {
        artifact::put(&format!("{prefix}/{part}"), &dir.join(part))
            .map_err(|_| Fault::worker("上传密封快照失败"))
    };
    let upload_part = |part: &str| -> Result<_> {
        if incremental {
            let index = blocks::upload(prefix, dir, &manifest, part)?;
            Ok((blocks::hash(&dir.join(part))?, Some(index)))
        } else {
            Ok((put(part)?, None))
        }
    };
    // 两路传输各自只处理一个密封文件。任一路失败也要等另一路结束，不能先发布清单。
    let mut record = |part: &str, (sha, index): (String, Option<V>)| {
        hashes[part] = json!(sha);
        if let Some(info) = index {
            hashes["blocksV1"][part] = info;
        }
    };
    if memory {
        let (work, pages) =
            parallel_parts(|| upload_part("work.enc"), || upload_part("memory.enc"))?;
        record("work.enc", work);
        record("memory.enc", pages);
    } else {
        record("work.enc", upload_part("work.enc")?);
    }
    hashes["manifest"] = json!(put("manifest")?);

    if let Some(domain) = keys::domain()? {
        if manifest["keyID"] == domain {
            hashes["recoveryDomain"] = json!(domain);
        }
    }
    Ok(hashes)
}

pub fn fetch(prefix: &str, dir: &Path, hashes: &V) -> Result<()> {
    if hashes.is_null() {
        return Ok(());
    }
    if let Some(domain) = hashes["recoveryDomain"].as_str() {
        if keys::domain()?.as_deref() != Some(domain) {
            return Err(Fault::conflict("检查点恢复域不匹配"));
        }
    }
    // 会话回迁时目录可能仍保留上一代快照，必须以数据库提交的摘要判断缓存命中。
    if PARTS.iter().all(|part| {
        use sha2::Digest;
        let Some(expected) = hashes[*part].as_str() else {
            return true;
        };
        let Ok(mut file) = regular(&dir.join(part)) else {
            return false;
        };
        let mut sha = Sha256::new();
        io::copy(&mut file, &mut sha).is_ok() && hex::encode(sha.finalize()) == expected
    }) {
        return Ok(());
    }
    let parent = dir.parent().ok_or_else(invalid)?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    // 增量块需先读取已验证的清单，旧对象仍按原始摘要直接下载。
    let download = |part: &str| {
        let sha = hashes[part].as_str().ok_or_else(invalid)?;
        if !hashes["blocksV1"][part].is_null() {
            return blocks::fetch(prefix, stage.path(), part, &hashes["blocksV1"][part], sha);
        }
        artifact::get(&format!("{prefix}/{part}"), &stage.path().join(part), sha)
            .map_err(|_| Fault::worker("下载或校验密封快照失败"))
    };
    download("manifest")?;
    if hashes["memory.enc"].is_null() {
        download("work.enc")?;
    } else {
        parallel_parts(|| download("work.enc"), || download("memory.enc"))?;
    }
    // 所有分片通过摘要校验后才替换残缺缓存，解密仍由原恢复流程验证归属。
    disk::remove(dir)?;
    fs::rename(stage.path(), dir)?;
    Ok(())
}

pub fn remove(prefix: &str) -> Result<()> {
    if artifact::enabled() {
        for part in PARTS {
            artifact::remove(&format!("{prefix}/{part}"))
                .map_err(|_| Fault::worker("清理远端快照失败"))?;
        }
    }
    Ok(())
}

// 固定密封文件的 inode，避免回收快照或替换远端缓存时打断并发恢复。
// 仅共享不可变密文，不链接工作盘。旧格式和不支持硬链接的挂载保留原恢复路径。
pub fn pin(dir: &Path, parent: &Path, memory: bool) -> Option<tempfile::TempDir> {
    let header = keys::header(dir).ok()?;
    if !matches!(header["format"].as_u64(), Some(3 | 4)) || header["memory"] != memory {
        return None;
    }
    fs::create_dir_all(parent).ok()?;
    let stage = tempfile::Builder::new()
        .prefix("sealed-")
        .tempdir_in(parent)
        .ok()?;
    for part in PARTS {
        if part == "memory.enc" && !memory {
            continue;
        }
        let source = dir.join(part);
        if !source.symlink_metadata().ok()?.is_file() {
            return None;
        }
        fs::hard_link(source, stage.path().join(part)).ok()?;
    }
    Some(stage)
}

// 同一个不可变快照的并发恢复共用只读输入。最后一个分支退出时同时回收密文链接和
// 临时内存文件，后台分页持有自己的只读 fd。普通快照分支单独解包，在线 Fork 可共享未交付子盘的只读数据块。
pub struct RestoreBatch {
    pub files: tempfile::TempDir,
    state: OnceLock<Result<tempfile::TempDir>>,
    fork: fork::ForkBatch,
}
impl RestoreBatch {
    pub fn pin(dir: &Path, parent: &Path, memory: bool) -> Option<Self> {
        Some(Self {
            files: pin(dir, parent, memory)?,
            state: OnceLock::new(),
            fork: fork::ForkBatch::default(),
        })
    }

    pub fn load(&self, point: &Checkpoint<'_>, work: &Path) -> Result<&Path> {
        self.restore(point, work, false)
    }

    pub fn load_fork(&self, point: &Checkpoint<'_>, work: &Path) -> Result<&Path> {
        self.restore(point, work, true)
    }

    fn restore(&self, point: &Checkpoint<'_>, work: &Path, live_fork: bool) -> Result<&Path> {
        // 每个请求独立校验归属、镜像、代次和密钥。禁止把失败或未写完的内存交给 runsc。
        let dir = self.files.path();
        let key = keys::resolve(&point.manifest(dir, true)?)?;
        let (_, state) = parallel_parts(
            || {
                let extract = || {
                    unpack(
                        &dir.join("work.enc"),
                        Some(work),
                        &point.identity("work"),
                        &key,
                    )
                };
                if live_fork {
                    self.fork.restore(work, extract)
                } else {
                    extract()
                }
            },
            || {
                self.state
                    .get_or_init(|| {
                        let state = tempfile::tempdir_in(dir)?;
                        unpack(
                            &dir.join("memory.enc"),
                            Some(state.path()),
                            &point.identity("memory"),
                            &key,
                        )?;
                        Ok(state)
                    })
                    .as_ref()
                    .map_err(Clone::clone)
            },
        )?;
        Ok(state.path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[test]
    fn pinned_files_survive_eviction_and_reject_links() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("snapshot");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("manifest"), r#"{"format":4,"memory":true}"#).unwrap();
        fs::write(source.join("work.enc"), b"work").unwrap();
        let pages = source.join("memory.enc");
        symlink("work.enc", &pages).unwrap();
        assert!(pin(&source, tmp.path(), true).is_none());
        fs::remove_file(&pages).unwrap();
        fs::write(&pages, b"pages").unwrap();
        let copy = pin(&source, tmp.path(), true).unwrap();
        let linked = copy.path().join("memory.enc");
        assert_eq!(
            pages.metadata().unwrap().ino(),
            linked.metadata().unwrap().ino()
        );
        fs::remove_dir_all(&source).unwrap();
        assert_eq!(fs::read(linked).unwrap(), b"pages");
        drop(copy);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
