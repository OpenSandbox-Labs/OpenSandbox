//! 可信根由部署方在桶外配置。只有发布节点需要私钥，Worker 不接受来自清单的公钥。
use super::*;
use openssl::{
    pkey::{Id, PKey, Public},
    sign::{Signer, Verifier},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
};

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
    // 接入的远端 Worker 只能验签，即使宿主上意外保留了发布机配置也不探测私钥。
    env::var("OPENSANDBOX_REMOTE_WORKER").as_deref() != Ok("1")
        && (private().exists() || env::var_os("OPENSANDBOX_DISTRIBUTION_SIGNING_KEY").is_some())
}
fn read_key(path: &Path, signing: bool) -> Result<Vec<u8>> {
    // 权限检查和读取使用同一个文件描述符，拒绝由链接替换信任根。
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    let uid = unsafe { libc::geteuid() };
    ensure!(meta.is_file(), "分发密钥必须为普通文件");
    if signing {
        ensure!(
            meta.uid() == uid && meta.mode() & 0o077 == 0,
            "签名私钥必须为当前用户的私有文件"
        );
    } else {
        ensure!(
            (meta.uid() == uid || meta.uid() == 0) && meta.mode() & 0o022 == 0,
            "分发公钥不能由其他用户修改"
        );
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub(super) fn verifier() -> Result<PKey<Public>> {
    let path = key_path("OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY", "pub");
    ensure!(path != private(), "分发公钥和私钥必须使用不同文件");
    let key = PKey::public_key_from_pem(&read_key(&path, false).context("无法读取分发验证公钥")?)?;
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
    // 与构建和 OverlayFS 挂载共用上限，拒绝无法挂载的清单，避免先下载和分配大量设备。
    ensure!(m.packs.len() <= build::MAX_PACKS, "too many data packs");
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
pub(super) fn verify_packs(dir: &Path, manifest: &Manifest) -> Result<()> {
    check_scope(&manifest.scope)?;
    ensure!(dir.ends_with(&manifest.scope), "scope mismatch");
    // 离线交付和回填源站都要求本机副本完整，不能联网补齐后才判定通过。
    check_objects(dir, manifest, false)?;
    for pack in &manifest.packs {
        devices::verify_local(dir, pack)?;
    }
    Ok(())
}
// 仅用于已验签的清单。已挂载视图的读取由 dm-verity 验证，热启动和心跳不再同步扫描大包。
pub(super) fn complete(dir: &Path, m: &Manifest) -> bool {
    m.packs.iter().all(|p| {
        let work = dir.join("devices").join(&p.id);
        dir.join(format!("packs/{}.erofs", p.id))
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() == p.bytes)
            && !work.join("nbd").exists()
            && !work.join("invalid").exists()
    }) && objects(m).all(|(rel, _, bound)| {
        dir.join(&rel).symlink_metadata().is_ok_and(|meta| {
            meta.is_file()
                && if rel.starts_with("verity/") {
                    meta.len() == bound
                } else {
                    meta.len() > 0 && meta.len() <= bound
                }
        })
    })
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
            check_objects(dir, &m, true)?;
        } else if !super::lazy() {
            // 切换到本地模式时，不能把上次仍依赖远端块的挂载当作已完整落盘。
            ensure!(complete(dir, &m), "缺少完整本地镜像或仍有按需挂载");
        }
        return Ok(Some(m));
    }
    // 不能用后来下载的同名清单为一个失去本地签名依据的旧挂载背书。
    ensure!(!mounted, "已挂载镜像缺少本地签名清单");
    if !artifact::enabled() {
        return Ok(None);
    }
    let index = format!("manifests/{image}.json");
    let Some(data) = artifact::signed_index(&format!("distribution/v2/{scope}/{index}"))? else {
        return Ok(None);
    };
    let manifest = verify(&data, scope, image, &verifier()?)?;
    // 先验证清单和元数据再落盘，中断的下载可以幂等重试。
    check_objects(dir, &manifest, true)?;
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
fn check_objects(dir: &Path, m: &Manifest, allow_fetch: bool) -> Result<()> {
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
            ensure!(allow_fetch, "本地副本缺少 {rel}");
            fs::create_dir_all(path.parent().unwrap())?;
            let key = format!("distribution/v2/{}/{rel}", m.scope);
            if rel.starts_with("verity/") && bound >= 4 << 20 {
                transport::fetch_object(&key, &path, sha, bound)?;
            } else {
                artifact::get_bounded(&key, &path, sha, bound)?;
            }
        }
    }
    Ok(())
}
pub(super) fn publish(dir: &Path, m: &Manifest) -> Result<()> {
    ensure!(publisher(), "未授权的镜像发布节点");
    let key = PKey::private_key_from_pem(&read_key(&private(), true)?)?;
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
    fn only_private_files_can_sign_and_trust_roots_cannot_be_redirected() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("key");
        atomic(&path, b"test")?;
        assert_eq!(read_key(&path, true)?, b"test");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(read_key(&path, true).is_err());
        assert_eq!(read_key(&path, false)?, b"test");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(read_key(&link, false).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660))?;
        assert!(read_key(&path, false).is_err());
        Ok(())
    }
    #[test]
    fn local_verification_rejects_missing_short_and_replaced_packs() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("public");
        let bytes = [8u8; 8192];
        let m = Manifest {
            version: 2,
            scope: "public".to_owned(),
            image: digest("image"),
            metadata: digest("metadata"),
            files: 1,
            logical_bytes: 48,
            packs: vec![Pack {
                id: digest(bytes),
                bytes: bytes.len() as u64,
                root: digest("verity-root"),
                verity: digest([0u8; 4096]),
            }],
        };
        assert!(load(&dir, &m.scope, &m.image, true).is_err());
        assert!(verify_packs(&dir, &m).is_err());
        let pack = dir.join(format!("packs/{}.erofs", m.packs[0].id));
        atomic(
            &dir.join(format!("metadata/{}.cfs", m.metadata)),
            b"metadata",
        )?;
        atomic(
            &dir.join(format!("verity/{}.verity", m.packs[0].verity)),
            &[0u8; 4096],
        )?;
        assert!(verify_packs(&dir, &m).is_err());
        atomic(&pack, &bytes[..4096])?;
        assert!(verify_packs(&dir, &m).is_err());
        atomic(&pack, &bytes)?;
        let work = dir.join("devices").join(&m.packs[0].id);
        assert!(complete(&dir, &m));
        assert!(!work.join("verified").exists());
        fs::write(work.join("nbd"), "1")?;
        assert!(!complete(&dir, &m));
        fs::remove_file(work.join("nbd"))?;
        verify_packs(&dir, &m)?;
        let meta = dir.join(format!("metadata/{}.cfs", m.metadata));
        fs::remove_file(&meta)?;
        assert!(verify_packs(&dir, &m).is_err());
        atomic(&meta, b"metadata")?;
        atomic(&pack, &[7u8; 8192])?;
        assert!(verify_packs(&dir, &m).is_err());
        let other = tmp.path().join("other");
        atomic(&other, &bytes)?;
        fs::remove_file(&pack)?;
        std::os::unix::fs::symlink(other, &pack)?;
        assert!(!complete(&dir, &m));
        assert!(verify_packs(&dir, &m).is_err());
        assert!(verify_packs(tmp.path(), &m).is_err());
        Ok(())
    }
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
        let other = PKey::public_key_from_pem(&PKey::generate_ed25519()?.public_key_to_pem()?)?;
        assert!(verify(&b, &m.scope, &m.image, &other).is_err());
        assert!(verify(&b, &scope("other"), &m.image, &pubkey).is_err());
        assert!(verify(&b, "public", &m.image, &pubkey).is_err());
        assert!(verify(&b, &m.scope, &digest("other"), &pubkey).is_err());
        data.manifest.packs[0].root = digest("mutated");
        assert!(verify(&serde_json::to_vec(&data)?, &m.scope, &m.image, &pubkey).is_err());
        for count in [build::MAX_PACKS, build::MAX_PACKS + 1] {
            data.manifest.packs = (0..count)
                .map(|n| Pack {
                    id: digest(n.to_be_bytes()),
                    ..m.packs[0].clone()
                })
                .collect();
            data.signature = hex::encode(
                Signer::new_without_digest(&key)?.sign_oneshot_to_vec(&payload(&data.manifest)?)?,
            );
            assert_eq!(
                verify(&serde_json::to_vec(&data)?, &m.scope, &m.image, &pubkey).is_ok(),
                count == build::MAX_PACKS
            );
        }
        assert!(check_scope("../../private").is_err());
        Ok(())
    }
}
