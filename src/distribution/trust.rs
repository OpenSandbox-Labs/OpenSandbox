//! 可信根由部署方在桶外配置。只有发布节点需要私钥，Worker 不接受来自清单的公钥。
use super::*;
use openssl::{
    pkey::{Id, PKey, Public},
    sign::{Signer, Verifier},
};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Write};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    manifest: Manifest,
    signature: String,
}

fn key_path(var: &str, ext: &str) -> PathBuf {
    env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/etc/opensandbox/distribution.{ext}")))
}
fn private() -> PathBuf {
    key_path("OPENSANDBOX_DISTRIBUTION_SIGNING_KEY", "key")
}
pub(super) fn publisher() -> bool {
    private().exists() || env::var_os("OPENSANDBOX_DISTRIBUTION_SIGNING_KEY").is_some()
}
pub(super) fn verifier() -> Result<PKey<Public>> {
    let path = key_path("OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY", "pub");
    let key = PKey::public_key_from_pem(&fs::read(path).context("未配置分发验证公钥")?)?;
    ensure!(key.id() == Id::ED25519, "expected Ed25519");
    Ok(key)
}
fn payload(m: &Manifest) -> Result<Vec<u8>> {
    let mut msg = b"OpenSandbox/image/v2\0".to_vec();
    serde_json::to_writer(&mut msg, m)?;
    Ok(msg)
}
fn verify(data: &[u8], scope: &str, image: &str, key: &PKey<Public>) -> Result<Manifest> {
    ensure!(data.len() <= 4 << 20, "oversized manifest");
    let Signed {
        manifest: m,
        signature,
    } = serde_json::from_slice(data)?;
    ensure!(
        m.version == 2 && m.scope == scope && m.image == image,
        "分发清单与工作区或镜像不符"
    );
    ensure!(
        Verifier::new_without_digest(key)?
            .verify_oneshot(&hex::decode(&signature)?, &payload(&m)?)?,
        "分发清单签名无效"
    );
    check_scope(scope)?;
    check_digest(image)?;
    check_digest(&m.metadata)?;
    let mut ids = HashSet::new();
    for p in &m.packs {
        check_digest(&p.id)?;
        check_digest(&p.verity)?;
        check_digest(&p.root)?;
        ensure!(
            p.bytes > 0 && p.bytes.is_multiple_of(4096) && ids.insert(&p.id),
            "invalid pack layout"
        );
    }
    super::transport::authorize(&m, &signature)?;
    Ok(m)
}
pub(super) fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing file parent")?;
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub(super) fn local(dir: &Path, scope: &str, image: &str) -> Result<Option<Manifest>> {
    check_scope(scope)?;
    check_digest(image)?;
    let path = dir.join(format!("manifests/{image}.json"));
    if !path.try_exists()? {
        return Ok(None);
    }
    let m = path.symlink_metadata()?;
    ensure!(m.is_file() && m.len() <= 4 << 20, "invalid signed index");
    Ok(Some(verify(&fs::read(&path)?, scope, image, &verifier()?)?))
}
pub(super) fn load(
    dir: &Path,
    scope: &str,
    image: &str,
    mounted: bool,
) -> Result<Option<Manifest>> {
    if let Some(m) = local(dir, scope, image)? {
        // 挂载前验已有文件，首次下载则复用流式校验结果，避免重复扫描大镜像的校验树。
        if !mounted {
            fetch(dir, &m)?;
        }
        return Ok(Some(m));
    }
    if !artifact::enabled() {
        return Ok(None);
    }
    let index = format!("manifests/{image}.json");
    let Some(data) = artifact::signed_index(&format!("distribution/v2/{scope}/{index}"))? else {
        return Ok(None);
    };
    let manifest = verify(&data, scope, image, &verifier()?)?;
    // 先验证清单和元数据再落盘，中断的下载可以幂等重试。
    fetch(dir, &manifest)?;
    atomic(&dir.join(index), &data)?;
    Ok(Some(manifest))
}
// veritysetup --no-superblock、4 KiB、SHA-256。大小由签名包长推导，不能采信远端自报长度。
fn tree_size(bytes: u64) -> u64 {
    let mut n = bytes / 4096;
    let mut total = 0;
    while n > 1 {
        n = n.div_ceil(128);
        total += n * 4096;
    }
    total
}
fn objects(m: &Manifest) -> impl Iterator<Item = (String, &str, u64)> {
    std::iter::once((
        format!("metadata/{}.cfs", m.metadata),
        m.metadata.as_str(),
        512 << 20,
    ))
    .chain(m.packs.iter().map(|p| {
        (
            format!("verity/{}.verity", p.verity),
            p.verity.as_str(),
            tree_size(p.bytes),
        )
    }))
}
fn fetch(dir: &Path, m: &Manifest) -> Result<()> {
    for (rel, sha, bound) in objects(m) {
        // 不同模板可能同时请求相同的元数据或校验树。
        let _lease = super::guard(dir, &format!("object-{sha}"))?;
        let path = dir.join(&rel);
        if path.try_exists()? {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file() && meta.len() <= bound,
                "invalid distribution metadata"
            );
            let mut hash = Sha256::new();
            std::io::copy(&mut File::open(&path)?, &mut hash)?;
            ensure!(hex::encode(hash.finalize()) == sha, "分发元数据损坏");
        } else {
            fs::create_dir_all(path.parent().unwrap())?;
            let key = format!("distribution/v2/{}/{rel}", m.scope);
            if rel.starts_with("verity/") && bound >= 4 << 20 {
                transport::fetch_tree(&key, &path, sha, bound)?;
            } else {
                artifact::get_bounded(&key, &path, sha, bound)?;
            }
        }
    }
    Ok(())
}
pub(super) fn publish(dir: &Path, m: &Manifest) -> Result<()> {
    let secret = private();
    let meta = secret.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o077 == 0,
        "签名私钥必须为本机私有文件"
    );
    let key = PKey::private_key_from_pem(&fs::read(secret)?)?;
    ensure!(key.id() == Id::ED25519, "expected Ed25519 signing key");
    let signed = Signed {
        manifest: m.clone(),
        signature: hex::encode(
            Signer::new_without_digest(&key)?.sign_oneshot_to_vec(&payload(m)?)?,
        ),
    };
    let data = serde_json::to_vec(&signed)?;
    verify(&data, &m.scope, &m.image, &verifier()?)?;
    let index = format!("manifests/{}.json", m.image);
    if artifact::enabled() {
        let prefix = format!("distribution/v2/{}", m.scope);
        for (rel, sha, _) in objects(m).chain(
            m.packs
                .iter()
                .map(|p| (format!("packs/{}.erofs", p.id), p.id.as_str(), p.bytes)),
        ) {
            let name = format!("{prefix}/{rel}");
            if !artifact::exists(&name)? {
                ensure!(
                    artifact::put_verified(&name, &dir.join(rel), sha)? == sha,
                    "镜像发布时内容发生变化"
                );
            }
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&data)?;
        // 最后发布签名索引；部分上传不能变成可见的模板版本。
        ensure!(
            artifact::put(&format!("{prefix}/{index}"), tmp.path())? == digest(&data),
            "发布清单失败"
        );
    }
    atomic(&dir.join(index), &data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_manifest_binds_workspace_and_packs() -> Result<()> {
        let key = PKey::generate_ed25519()?;
        let pubkey = PKey::public_key_from_pem(&key.public_key_to_pem()?)?;
        let m = Manifest {
            version: 2,
            scope: scope("owner"),
            image: digest("image"),
            metadata: digest("metadata"),
            files: 1,
            logical_bytes: 48,
            packs: vec![Pack {
                id: digest("pack"),
                bytes: 8192,
                root: digest("verity-root"),
                verity: digest("tree"),
            }],
        };
        let mut data = Signed {
            manifest: m.clone(),
            signature: hex::encode(
                Signer::new_without_digest(&key)?.sign_oneshot_to_vec(&payload(&m)?)?,
            ),
        };
        let b = serde_json::to_vec(&data)?;
        assert_eq!(verify(&b, &m.scope, &m.image, &pubkey)?, m);
        assert!(verify(&b, &scope("other"), &m.image, &pubkey).is_err());
        assert!(verify(&b, "public", &m.image, &pubkey).is_err());
        assert!(verify(&b, &m.scope, &digest("other"), &pubkey).is_err());
        data.manifest.packs[0].root = digest("mutated");
        assert!(verify(&serde_json::to_vec(&data)?, &m.scope, &m.image, &pubkey).is_err());
        assert!(check_scope("../../private").is_err());
        Ok(())
    }
}
