//! 同一份密封快照的并发分支可从首个尚未交付的子盘读取，绝不读取已经解冻的父盘。
use super::*;
use std::{
    path::PathBuf,
    sync::{Mutex, mpsc},
};

struct Lease {
    work: PathBuf,
    _done: mpsc::Sender<()>,
}

#[derive(Default)]
pub(super) struct ForkBatch(Mutex<Option<mpsc::Sender<mpsc::Sender<Lease>>>>);

impl ForkBatch {
    pub(super) fn restore(&self, work: &Path, unpack: impl FnOnce() -> Result<()>) -> Result<()> {
        if !disk::xfs::ready(work) {
            return unpack();
        }
        self.share(work, unpack, |source| disk::copy(source, work))
    }

    fn share(
        &self,
        work: &Path,
        unpack: impl FnOnce() -> Result<()>,
        clone: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| invalid())?;
        if let Some(queue) = active.as_ref() {
            let (send, receive) = mpsc::channel();
            queue.send(send).map_err(|_| invalid())?;
            drop(active);
            // 首盘容量不足或认证失败时，兄弟盘仍独立走密封恢复，不能读取半成品。
            let Ok(lease) = receive.recv() else {
                return unpack();
            };
            return clone(&lease.work);
        }
        let (queue, waiting) = mpsc::channel();
        *active = Some(queue);
        drop(active);
        let result = unpack();
        // 先关闭登记窗口。之后的新分支不能获得本轮首盘路径。
        self.0.lock().map_err(|_| invalid())?.take();
        result?;
        let (done, finished) = mpsc::channel();
        for reply in waiting {
            let _ = reply.send(Lease {
                work: work.to_owned(),
                _done: done.clone(),
            });
        }
        // 所有读者释放 Lease 后才可启动首盘的客体，避免并发写或提前清理工作盘。
        drop(done);
        let _ = finished.recv();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn owner_waits_for_every_reader_and_closes_registration() {
        let batch = ForkBatch::default();
        std::thread::scope(|threads| {
            let (tickets, readers) = mpsc::channel();
            let (complete, check) = mpsc::channel();
            let batch = &batch;
            threads.spawn(move || {
                batch
                    .share(
                        Path::new("first"),
                        || {
                            for _ in 0..2 {
                                let (send, receive) = mpsc::channel();
                                batch
                                    .0
                                    .lock()
                                    .unwrap()
                                    .as_ref()
                                    .unwrap()
                                    .send(send)
                                    .unwrap();
                                tickets.send(receive).unwrap();
                            }
                            Ok(())
                        },
                        |_| panic!(),
                    )
                    .unwrap();
                complete.send(()).unwrap();
            });
            let read = || {
                readers
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
            };
            let first = read();
            let second = read();
            assert_eq!(first.work, Path::new("first"));
            assert!(batch.0.lock().unwrap().is_none());
            drop(first);
            assert!(check.try_recv().is_err());
            drop(second);
            check.recv_timeout(Duration::from_secs(3)).unwrap();
        });
    }

    #[test]
    fn owner_error_never_exposes_partial_work() {
        let batch = ForkBatch::default();
        let (send, receive) = mpsc::channel();
        let result = batch.share(
            Path::new("incomplete"),
            || {
                batch
                    .0
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .send(send)
                    .unwrap();
                Err(invalid())
            },
            |_| panic!(),
        );
        assert!(result.is_err());
        assert!(receive.recv().is_err());
        assert!(batch.0.lock().unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "需要启用项目配额和 reflink 的一次性 XFS 及 filefrag"]
    fn xfs_shared_extents() {
        assert!(std::env::var_os("OPENSANDBOX_XFS_ROOT").is_some());
        let temp = tempfile::tempdir_in(disk::xfs::root()).unwrap();
        let first = temp.path().join("first");
        let next = temp.path().join("next");
        for path in [&first, &next] {
            disk::xfs::create(path, 16).unwrap();
        }
        let a = first.join("data");
        let b = next.join("data");
        let data = vec![42u8; 2 << 20];
        fs::write(&a, &data).unwrap();
        File::open(&a).unwrap().sync_all().unwrap();
        let batch = ForkBatch::default();
        let (queue, waiting) = mpsc::channel();
        *batch.0.lock().unwrap() = Some(queue);
        std::thread::scope(|threads| {
            threads.spawn(|| batch.restore(&next, || panic!("应使用已解密子盘")).unwrap());
            let reply = waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            let (done, finished) = mpsc::channel();
            assert!(
                reply
                    .send(Lease {
                        work: first.clone(),
                        _done: done
                    })
                    .is_ok()
            );
            assert!(matches!(
                finished.recv_timeout(Duration::from_secs(95)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        });
        assert_ne!(a.metadata().unwrap().ino(), b.metadata().unwrap().ino());
        let output = Command::new("filefrag")
            .args(["-v", "-s"])
            .arg(&b)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("shared")
        );
        let (quota, free) = disk::xfs::space(&next).unwrap();
        assert!(quota - free >= data.len() as u64);
        fs::write(&a, b"changed").unwrap();
        assert_eq!(fs::read(&b).unwrap(), data);
        for path in [&first, &next] {
            disk::xfs::remove(path).unwrap();
        }
    }
}
