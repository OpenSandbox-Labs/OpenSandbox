//! 归档和解包只在运行时容器内执行。控制器持有密钥和密封制品，不落地明文。
use super::*;

fn pod_tar(sid: &str, part: &str, input: bool) -> Command {
    let mut cmd = crate::ack::transfer(sid, input);
    cmd.arg("/usr/bin/timeout");
    let dir = Path::new("/opensandbox/.state/runs/opensandbox/worker/node-local")
        .join(sid)
        .join(part);
    let mut cmd = archive(cmd, &dir);
    cmd.arg("--gzip");
    cmd
}

impl Checkpoint<'_> {
    pub fn save_pod(&self, sid: &str, dest: &Path, memory: bool) -> Result<u64> {
        if !safe_id(sid) {
            return Err(invalid());
        }
        self.seal(
            dest,
            pod_tar(sid, "work", false),
            memory.then(|| pod_tar(sid, "captured", false)),
            true,
        )
    }

    pub fn load_pod(&self, sid: &str, source: &Path, memory: bool) -> Result<()> {
        let manifest = self.manifest(source, memory)?;
        if !safe_id(sid) || manifest["format"] != 4 {
            return Err(invalid());
        }
        let key = keys::resolve(&manifest)?;
        // 分叉时目标 Pod 与制品来源不同。认证绑定原实例，解包仅写入新 Pod 的空目录。
        let restore = |part: &str, dir: &str| {
            let mut cmd = pod_tar(sid, dir, true);
            cmd.arg("--keep-old-files");
            let stream = regular(&source.join(format!("{part}.enc")))?;
            extract(cmd, stream, &self.identity(part), &key, true)
        };
        restore("work", "work")?;
        if memory {
            restore("memory", "captured")?;
        }
        Ok(())
    }
}
