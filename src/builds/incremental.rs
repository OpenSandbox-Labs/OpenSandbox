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

pub(super) fn fetch(cache: &Path, blobs: &Path, hash: &str) -> Result<()> {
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
        artifact::get(&key(hash), &entry, hash)?;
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
        let layout = tmp.join(id);
        super::super::pull(&tmp.join("worker"), &layout, id)?;
        super::super::umoci(&layout, "unpack", &[tmp.join(format!("root-{id}")).to_str().unwrap()])
    }
}
