//! 仅改变远端布局。索引保留原盐与块顺序，恢复时可逐字节重建本地 v4。
use super::*;
use crate::artifact;
use sha2::Digest;

pub(super) fn hash(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut regular(path)?, &mut sha)?;
    Ok(hex::encode(sha.finalize()))
}

struct Scope {
    key: Key,
    identity: String,
    scope: [u8; 32],
}
impl Scope {
    fn new(m: &V, part: &str) -> Result<Self> {
        let key = keys::resolve(m)?;
        let cp = Checkpoint {
            origin: m["sid"].as_str().ok_or_else(invalid)?,
            generation: m["generation"].as_u64().ok_or_else(invalid)?,
            image: m["image"].as_str().ok_or_else(invalid)?,
        };
        let name = part.strip_suffix(".enc").ok_or_else(invalid)?;
        // 同一实例的同类数据才允许跨代复用，快照身份和代次仍由原 v4 认证。
        let scope = key.derive(format!("blocks/v1/{}/{name}", cp.origin).as_bytes());
        Ok(Self {
            key,
            identity: cp.identity(name),
            scope,
        })
    }
    fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        // 每个不同明文使用独立子密钥。地址取密文摘要，桶内无法直接比对猜测的明文。
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.scope).unwrap();
        mac.update(data);
        let id = mac.finalize().into_bytes();
        let mut tag = [0; 16];
        let body = encrypt_aead(
            Cipher::aes_256_gcm(),
            &self.key.derive(&id),
            Some(&[0; 12]),
            &self.scope,
            data,
            &mut tag,
        )
        .map_err(|_| invalid())?;
        Ok([&id[..], &tag, &body].concat())
    }
    fn open(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if !(48..=MIB as usize + 48).contains(&blob.len()) {
            return Err(invalid());
        }
        decrypt_aead(
            Cipher::aes_256_gcm(),
            &self.key.derive(&blob[..32]),
            Some(&[0; 12]),
            &self.scope,
            &blob[48..],
            &blob[32..48],
        )
        .map_err(|_| invalid())
    }
    fn split(
        &self,
        mut src: impl Read,
        mut put: impl FnMut(&str, &[u8]) -> Result<bool>,
    ) -> Result<(Vec<u8>, usize)> {
        let mut salt = [0; 16];
        src.read_exact(&mut salt)?;
        let key = self.key.derive(&salt);
        let mut index = salt.to_vec();
        let mut reused = 0;
        for n in 0u128.. {
            let mut tag = [0; 16];
            src.read_exact(&mut tag).map_err(|_| invalid())?;
            let mut body = Vec::new();
            src.by_ref().take(MIB).read_to_end(&mut body)?;
            let data = decrypt_aead(
                Cipher::aes_256_gcm(),
                &key,
                Some(&n.to_le_bytes()[..12]),
                self.identity.as_bytes(),
                &body,
                &tag,
            )
            .map_err(|_| invalid())?;
            let blob = self.seal(&data)?;
            let sha = Sha256::digest(&blob);
            reused += usize::from(put(&hex::encode(sha), &blob)?);
            index.extend_from_slice(&sha);
            if body.len() < MIB as usize {
                break;
            }
        }
        Ok((index, reused))
    }
    fn join(
        &self,
        index: &[u8],
        mut dst: impl Write,
        mut get: impl FnMut(&str) -> Result<Vec<u8>>,
    ) -> Result<()> {
        if index.len() < 48 || index.len() % 32 != 16 {
            return Err(invalid());
        }
        let key = self.key.derive(&index[..16]);
        dst.write_all(&index[..16])?;
        let chunks = index[16..].chunks_exact(32);
        let count = chunks.len();
        for (n, sha) in chunks.enumerate() {
            let blob = get(&hex::encode(sha))?;
            let data = self.open(&blob)?;
            if (data.len() < MIB as usize) != (n + 1 == count) {
                return Err(invalid());
            }
            // 索引摘要先与数据库比对，块下载也验证摘要，只有原数据可使用原盐与序号。
            let mut tag = [0; 16];
            let body = encrypt_aead(
                Cipher::aes_256_gcm(),
                &key,
                Some(&(n as u128).to_le_bytes()[..12]),
                self.identity.as_bytes(),
                &data,
                &mut tag,
            )
            .map_err(|_| invalid())?;
            dst.write_all(&tag)?;
            dst.write_all(&body)?;
        }
        Ok(())
    }
}

pub(super) fn upload(prefix: &str, dir: &Path, m: &V, part: &str) -> Result<V> {
    let scope = Scope::new(m, part)?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("sealed");
    let (index, reused) = scope.split(regular(&dir.join(part))?, |sha, blob| {
        let key = format!("blocks/v1/{sha}");
        if artifact::exists(&key).map_err(|_| Fault::worker("查询增量块失败"))? {
            return Ok(true);
        }
        fs::write(&path, blob)?;
        artifact::put(&key, &path).map_err(|_| Fault::worker("上传增量块失败"))?;
        Ok(false)
    })?;
    fs::write(&path, &index)?;
    let sha = artifact::put(&format!("{prefix}/{part}"), &path)
        .map_err(|_| Fault::worker("上传增量索引失败"))?;
    Ok(json!({"sha":sha,"blocks":index.len()/32,"reused":reused}))
}

pub(super) fn fetch(prefix: &str, dir: &Path, part: &str, info: &V, expected: &str) -> Result<()> {
    let scope = Scope::new(&keys::header(dir)?, part)?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("sealed");
    artifact::get(
        &format!("{prefix}/{part}"),
        &path,
        info["sha"].as_str().ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    let index = fs::read(&path)?;
    let dst = dir.join(part);
    let mut file = File::create_new(&dst)?;
    scope.join(&index, &mut file, |sha| {
        artifact::get(&format!("blocks/v1/{sha}"), &path, sha).map_err(|_| invalid())?;
        Ok(fs::read(&path)?)
    })?;
    file.sync_all()?;
    if hash(&dst)? != expected {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/blocks/tests.rs"]
mod tests;
