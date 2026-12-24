//! 仅供本机自动伸缩使用。回收只作为优化，不能用预计回收量降低缩容准入下界。
use super::{MIB, counter, read};
use std::{fs, io, path::Path, time::Duration};

pub(crate) fn cold_pages(cg: &Path, bundle: &Path) -> io::Result<u64> {
    let control = cg.join("memory.reclaim");
    let marker = bundle.join(".memory-reclaim");
    // 冷却期与执行实例一起保留，Worker 重启或切换控制副本不应重复扫描。
    if !control.exists()
        || marker.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
            t.elapsed().unwrap_or_default() < Duration::from_secs(30)
        })
    {
        return Ok(0);
    }
    let stat = fs::read_to_string(cg.join("memory.stat"))?;
    // tmpfs、共享内存及尚未写回的文件页不能作为可回收预算。
    let clean = counter(&stat, "file")
        .saturating_sub(counter(&stat, "shmem"))
        .saturating_sub(counter(&stat, "file_dirty"))
        .saturating_sub(counter(&stat, "file_writeback"));
    let cold = counter(&stat, "inactive_file").min(clean);
    let bytes = cold.saturating_sub(16 * MIB).min(32 * MIB);
    if bytes < 4 * MIB {
        return Ok(0);
    }
    fs::write(marker, b"1")?;
    let before = read(&cg.join("memory.current")).ok();
    // 旧内核不认识 swappiness 参数时，只有明确禁止交换的实例可用旧接口。
    let mut result = fs::write(&control, format!("{bytes} swappiness=0"));
    if result.as_ref().is_err_and(|e| e.raw_os_error() == Some(libc::EINVAL))
        && read(&cg.join("memory.swap.max")).ok() == Some(0)
    {
        result = fs::write(control, bytes.to_string());
    }
    if let Err(e) = result
        && e.raw_os_error() != Some(libc::EAGAIN)
    {
        return Err(e);
    }
    // EAGAIN 可能只回收部分页，记录实际净变化；计费与准入仍独立读取 cgroup。
    let after = read(&cg.join("memory.current")).ok();
    let delta = before.zip(after).map_or(0, |(a, b)| a.saturating_sub(b));
    tracing::info!(group = ?cg, requested = bytes, net_bytes = delta, "主动回收冷文件页");
    Ok(delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "由 tests/memory-reclaim.sh 创建独立 cgroup"]
    fn reclaim_fixture() -> io::Result<()> {
        let sid = std::env::var("RECLAIM_TEST_ID").unwrap();
        assert!(sid.starts_with("os-reclaim-") && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        let cg = Path::new("/sys/fs/cgroup").join(sid);
        let bundle = tempfile::tempdir()?;
        let bytes = cold_pages(&cg, bundle.path())?;
        assert!(bytes > 0, "没有观测到实际回收");
        let marker = bundle.path().join(".memory-reclaim");
        let first = marker.metadata()?.modified()?;
        assert_eq!(cold_pages(&cg, bundle.path())?, 0);
        assert_eq!(marker.metadata()?.modified()?, first);
        println!("reclaimed_bytes={bytes}");
        Ok(())
    }
}
