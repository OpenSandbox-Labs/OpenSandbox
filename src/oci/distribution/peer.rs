//! 只读访问管理员挂载的其他 Worker 副本，不接受租户提供的地址和路径。
use super::{layout, sha};
use std::{
    env,
    ffi::CString,
    fs::File,
    io::Read,
    os::unix::{fs::MetadataExt, io::FromRawFd},
    path::Path,
};

pub(super) const LIMIT: u64 = 2 * layout::LIMIT + 8;

pub(super) async fn load(manifest: &str, hash: &str) -> Option<Vec<u8>> {
    let roots = env::var_os("OPENSANDBOX_OCI_PEERS")?;
    let key = sha(manifest).ok()?.to_owned();
    let hash = hash.to_owned();
    // 网络挂载延迟不能无限阻塞本节点的缓存事务。超时后仍由原制品存储兜底。
    let read = tokio::task::spawn_blocking(move || {
        env::split_paths(&roots)
            .filter(|p| p.is_absolute())
            .find_map(|root| read_archive(&root.join(&key).join("archive"), &hash))
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), read)
        .await
        .ok()?
        .ok()?
}

fn read_archive(path: &Path, hash: &str) -> Option<Vec<u8>> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // 在同一次打开中禁止所有中间目录和末端文件的符号链接，旧内核不支持时直接回源。
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return None;
    }
    let file = unsafe { File::from_raw_fd(fd as _) };
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT && crate::model::digest(&bytes) == hash).then_some(bytes)
}
