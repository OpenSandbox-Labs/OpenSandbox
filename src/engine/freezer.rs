//! Worker 私有 gVisor 控制管道。交互失败时必须用独立 runsc state 对账。
use super::*;
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Child,
    runtime::Handle,
};

pub(super) type Freezer = Option<Arc<Mutex<Child>>>;

impl Engine {
    pub(crate) fn start_freezer(&mut self) -> std::io::Result<()> {
        let child = tokio::process::Command::new(self.cache.join("runsc-control"))
            .arg(self.root.join("runsc"))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        self.freezer = Some(Arc::new(Mutex::new(child)));
        Ok(())
    }

    pub(crate) fn try_freezer(&self, sid: &str, sleep: bool) -> Option<Result<()>> {
        let runtime = Handle::try_current().ok()?;
        let mut child = self.freezer.as_ref()?.try_lock().ok()?;
        // 其他实例正在切换或子进程已退出时走独立 CLI，故障不阻塞其他沙箱。
        if child.try_wait().ok()?.is_some() {
            return None;
        }
        let action = if sleep { "pause" } else { "resume" };
        let request = format!("{action} {sid}\n");
        let status = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(8), async {
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(request.as_bytes())
                    .await?;
                child.stdout.as_mut().unwrap().read_u8().await
            })
            .await
        });
        Some(match status {
            Ok(Ok(1)) => Ok(()),
            Ok(Ok(0)) => Err(Fault::worker(format!("gVisor {action} 执行失败"))),
            _ => {
                // 已投递时不能再用 CLI 重放。先回收旧通道，交由原有失败路径核对持久状态。
                let _ = runtime.block_on(child.kill());
                Err(Fault::worker("gVisor 状态回执丢失"))
            }
        })
    }
}
