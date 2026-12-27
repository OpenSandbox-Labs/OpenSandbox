//! 仅供本机自动伸缩使用。回收只作为优化，不能用预计回收量降低缩容准入下界。
use super::{MIB, counter, read};
use std::{fs, io, path::Path, time::Duration};

// 宿主 PSI 告急时加快回收；映射中的库和模型可能被其他实例复用，保守扣除。
fn budget(stat: &str, urgent: bool) -> u64 {
    let clean = counter(stat, "file")
        .saturating_sub(counter(stat, "shmem"))
        .saturating_sub(counter(stat, "file_dirty"))
        .saturating_sub(counter(stat, "file_writeback"))
        .saturating_sub(counter(stat, "file_mapped"));
    let cold = counter(stat, "inactive_file").min(clean);
    let (keep, limit) = if urgent { (8, 64) } else { (16, 32) };
    cold.saturating_sub(keep * MIB).min(limit * MIB)
}

pub(crate) fn cold_pages(cg: &Path, bundle: &Path, urgent: bool) -> io::Result<u64> {
    let control = cg.join("memory.reclaim");
    let marker = bundle.join(".memory-reclaim");
    // 冷却期与执行实例一起保留，Worker 重启或切换控制副本不应重复扫描。
    if !control.exists()
        || marker.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
            t.elapsed().unwrap_or_default() < Duration::from_secs(if urgent { 10 } else { 30 })
        })
    {
        return Ok(0);
    }
    let stat = fs::read_to_string(cg.join("memory.stat"))?;
    let bytes = budget(&stat, urgent);
    if bytes < 4 * MIB {
        return Ok(0);
    }
    fs::write(marker, b"1")?;
    let before = read(&cg.join("memory.current")).ok();
    // 旧内核不认识 swappiness 参数时，只有明确禁止交换的实例可用旧接口。
    let mut result = fs::write(&control, format!("{bytes} swappiness=0"));
    if result
        .as_ref()
        .is_err_and(|e| e.raw_os_error() == Some(libc::EINVAL))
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
    fn reclaim_under_pressure() {
        let cold = "file 134217728\ninactive_file 134217728";
        assert_eq!(budget(cold, false), 32 * MIB);
        assert_eq!(budget(cold, true), 64 * MIB);
        assert_eq!(budget(&format!("{cold}\nfile_mapped 134217728"), true), 0);
    }

    #[test]
    #[ignore = "由 tests/memory-reclaim.sh 创建独立 cgroup"]
    fn reclaim_fixture() -> io::Result<()> {
        let sid = std::env::var("RECLAIM_TEST_ID").unwrap();
        assert!(
            sid.starts_with("os-reclaim-")
                && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        let cg = Path::new("/sys/fs/cgroup").join(sid);
        let bundle = tempfile::tempdir()?;
        let bytes = cold_pages(&cg, bundle.path(), false)?;
        assert!(bytes > 0, "没有观测到实际回收");
        let marker = bundle.path().join(".memory-reclaim");
        let first = marker.metadata()?.modified()?;
        assert_eq!(cold_pages(&cg, bundle.path(), false)?, 0);
        assert_eq!(marker.metadata()?.modified()?, first);
        println!("reclaimed_bytes={bytes}");
        Ok(())
    }
}
