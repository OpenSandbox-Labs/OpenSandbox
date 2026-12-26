//! 所有版本复用同一个只读 blob 缓存。调用方持有本机 OCI 目录锁。
use super::{Result, artifact, fs, key, sha};
use sha2::{Digest, Sha256};
use std::{io, path::Path};

fn verified(path: &Path, hash: &str) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut digest)?;
    Ok(hex::encode(digest.finalize()) == hash)
}

// 只读取运维挂载的只读缓存。对端不可用时跳过，超时读任务不能发布迟到的结果。
fn peer(pool: &Path, hash: &str, size: u64) -> Option<tempfile::NamedTempFile> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    use std::{
        env,
        io::Read,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    let paths = env::var_os("OPENSANDBOX_BLOB_PEERS")?;
    let file = tempfile::NamedTempFile::new_in(pool).ok()?;
    let digest = hash.to_owned();
    // 目录锁只约束正常读取。网络文件系统卡住时至多占用一个后台线程。
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::Acquire) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let started = std::thread::Builder::new()
        .name("oci-peer".into())
        .spawn(move || {
            let mut file = file;
            let hit = env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .any(|root| {
                    let path = root.join("sha256").join(&digest);
                    let Ok(fd) = openat2(
                        rustix::fs::CWD,
                        path,
                        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
                        Mode::empty(),
                        ResolveFlags::NO_SYMLINKS,
                    ) else {
                        return false;
                    };
                    let source = fs::File::from(fd);
                    if !source
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == size)
                    {
                        return false;
                    }
                    use std::io::Seek;
                    file.rewind().is_ok()
                        && io::copy(&mut source.take(size), &mut file).ok() == Some(size)
                        && verified(file.path(), &digest).unwrap_or(false)
                });
            BUSY.store(false, Ordering::Release);
            if hit {
                let _ = tx.send(file);
            }
        });
    if started.is_err() {
        BUSY.store(false, Ordering::Release);
        return None;
    }
    rx.recv_timeout(Duration::from_secs(3)).ok()
}

pub(super) fn fetch(cache: &Path, blobs: &Path, hash: &str, size: Option<u64>) -> Result<()> {
    let pool = cache.join("oci-blobs/sha256");
    fs::create_dir_all(&pool)?;
    let entry = pool.join(sha(hash)?);
    let target = blobs.join(hash);
    if target.try_exists()? {
        // 清单可能重复引用同一层，临时布局中只需一个目录项。
        return Ok(());
    }
    if !verified(&entry, hash)? {
        // 下载完成并校验后才替换缓存，避免让中断的下载污染并发读取。
        if let Some(file) = size.and_then(|n| peer(&pool, hash, n)) {
            file.persist(&entry)?;
        } else {
            artifact::get(&key(hash), &entry, hash)?;
        }
    }
    fs::hard_link(entry, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    #[ignore = "通过 tests/incremental-image.mjs 准备 OCI 与 HTTP 计量端点"]
    fn transfer_fixture() -> Result<()> {
        let tmp = env::var("IMAGE_TRANSFER_ROOT")?;
        let tmp = Path::new(&tmp);
        let id = env::var("IMAGE_TRANSFER_ID")?;
        let id = sha(&id)?;
        super::super::publish(&tmp.join("layout"), id)?;
        super::super::prepare(&tmp.join("worker"), id, None)?;
        Ok(())
    }
}
