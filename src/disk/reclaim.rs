//! 仅在 Worker 本机回收。回收只作为优化，不能用预计回收量降低缩容准入下界。
use super::{MIB, counter, read};
use std::{fs, io, path::Path, time::Duration};

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};

static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
static MEASURED: AtomicU64 = AtomicU64::new(0);
static NET: AtomicI64 = AtomicI64::new(0);

// 进程生命周期内累计，采样丢失不推算收益。并发分配可使实际净值为负。
pub(crate) fn counters() -> serde_json::Value {
    serde_json::json!({"reclaimAttempts":ATTEMPTS.load(Relaxed),
        "reclaimMeasured":MEASURED.load(Relaxed),"reclaimNetBytes":NET.load(Relaxed)})
}

// gVisor 的客体内存可能由 memfd 承载，计入 shmem。共享文件页不能算作迁走可释放量。
pub(crate) fn private_bytes(sid: &str) -> Option<u64> {
    let stat = fs::read_to_string(super::group(sid).join("memory.stat")).ok()?;
    let field = |key: &str| {
        stat.lines().find_map(|line| {
            let (k, v) = line.split_once(' ')?;
            if k == key {
                v.parse::<u64>().ok()
            } else {
                None
            }
        })
    };
    Some(field("anon")? + field("shmem")?)
}

// 宿主 PSI 告急时加快回收；映射中的库和模型可能被其他实例复用，保守扣除。
fn reclaimable(stat: &str) -> u64 {
    let clean = counter(stat, "file")
        .saturating_sub(counter(stat, "shmem"))
        .saturating_sub(counter(stat, "file_dirty"))
        .saturating_sub(counter(stat, "file_writeback"))
        .saturating_sub(counter(stat, "file_mapped"));
    counter(stat, "inactive_file").min(clean)
}

fn budget(stat: &str, urgent: bool) -> u64 {
    let cold = reclaimable(stat);
    let (keep, limit) = if urgent { (8, 64) } else { (16, 32) };
    cold.saturating_sub(keep * MIB).min(limit * MIB)
}

// 多数空闲实例只有匿名堆和在用映射。未达到预算时避免持锁唤起客体或查询数据库。
pub(crate) fn eligible(sid: &str, urgent: bool) -> bool {
    fs::read_to_string(super::group(sid).join("memory.stat"))
        .is_ok_and(|stat| budget(&stat, urgent) >= 4 * MIB)
}

pub(crate) fn cold_pages(cg: &Path, bundle: &Path, urgent: bool) -> io::Result<Option<i64>> {
    let control = cg.join("memory.reclaim");
    let marker = bundle.join(".memory-reclaim");
    // 冷却期与执行实例一起保留，Worker 重启或切换控制副本不应重复扫描。
    if !control.exists()
        || marker.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
            t.elapsed().unwrap_or_default() < Duration::from_secs(if urgent { 10 } else { 30 })
        })
    {
        return Ok(None);
    }
    let stat = fs::read_to_string(cg.join("memory.stat"))?;
    let bytes = budget(&stat, urgent);
    if bytes < 4 * MIB {
        return Ok(None);
    }
    fs::write(marker, b"1")?;
    let before = read(&cg.join("memory.current")).ok();
    ATTEMPTS.fetch_add(1, Relaxed);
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
    let delta = before.zip(after).map(|(a, b)| a as i64 - b as i64);
    if let Some(bytes) = delta {
        NET.fetch_add(bytes, Relaxed);
        MEASURED.fetch_add(1, Relaxed);
    }
    tracing::info!(group = ?cg, requested = bytes, net_bytes = ?delta, "主动回收冷文件页");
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
        for key in ["file_mapped", "file_dirty", "file_writeback", "shmem"] {
            assert_eq!(budget(&format!("{cold}\n{key} 134217728"), true), 0);
        }
        assert_eq!(budget("file 104857600", true), 0);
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
        let eligible = reclaimable(&fs::read_to_string(cg.join("memory.stat"))?);
        let bytes = cold_pages(&cg, bundle.path(), true)?.expect("没有观测到净值");
        assert!(
            eligible > 0 && bytes >= eligible as i64 / 2,
            "回收不足干净冷页的一半"
        );
        assert!(bytes > 0, "没有观测到实际回收");
        let marker = bundle.path().join(".memory-reclaim");
        let first = marker.metadata()?.modified()?;
        assert_eq!(cold_pages(&cg, bundle.path(), true)?, None);
        assert_eq!(marker.metadata()?.modified()?, first);
        println!("reclaimable_bytes={eligible} reclaimed_bytes={bytes}");
        Ok(())
    }
}
