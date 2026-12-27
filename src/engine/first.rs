//! 只预连接标准命令入口。短窗口内复用一次，避免在池中为每个空闲实例保留 runsc。
use super::*;
use std::{
    collections::HashMap,
    process::Child,
    sync::{Arc, Mutex},
};

type Slot = Arc<Mutex<Option<Child>>>;
pub(super) type Channels = Arc<Mutex<HashMap<String, Slot>>>;

impl Engine {
    pub(crate) fn prepare_command(&self, sid: &str) {
        if std::env::var_os("OPENSANDBOX_COMMAND_PRECONNECT").is_some_and(|v| v == "0")
            || self.bundle(sid).join("browser.json").exists()
            || self.bundle(sid).join("client.json").exists()
        {
            return;
        }
        let mut channels = self.channels.lock().unwrap();
        if channels.len() >= 16 || channels.contains_key(sid) {
            return;
        }
        let Ok(stderr) = memfd(&[]) else { return };
        // 与普通 exec 完全相同的无特权用户。此时没有用户输入，授权仍在真实 RPC 时执行。
        let Ok(child) = self
            .cmd(false)
            .args([
                "exec",
                "--user=1000:1000",
                "--cwd=/home/user",
                sid,
                "/bin/opensandbox-guest",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
        else {
            return;
        };
        let slot = Arc::new(Mutex::new(Some(child)));
        let id = sid.to_owned();
        channels.insert(id.clone(), slot.clone());
        let channels = self.channels.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            // 清理只作用于当前连接，不能关闭同 ID 恢复后的新代。冻结时也会等清理完成。
            tokio::task::spawn_blocking(move || {
                close(&slot);
                let mut map = channels.lock().unwrap();
                if map.get(&id).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                    map.remove(&id);
                }
            });
        });
    }

    pub(super) fn drain_command(&self, sid: &str) {
        let slot = self.channels.lock().unwrap().remove(sid);
        if let Some(slot) = slot {
            close(&slot);
        }
    }

    pub(super) fn first_command(
        &self,
        sid: &str,
        data: &[u8],
        timeout: u64,
    ) -> Option<Result<Vec<u8>>> {
        // 仅写一个 PIPE_BUF，避免用户大包在尚未读入的匿名管道上阻塞。
        if data.len() > 4096 {
            return None;
        }
        let slot = self.channels.lock().unwrap().remove(sid)?;
        let mut child = slot.lock().unwrap().take()?;
        if matches!(child.try_wait(), Ok(Some(_))) {
            return None;
        }
        // 开始投递后即使写入或读回失败也不重试，避免命令重复产生副作用。
        let written = child.stdin.take().unwrap().write_all(data);
        let result = Self::finish(child, "exec", timeout);
        Some(written.map_err(Fault::from).and(result))
    }
}

fn close(slot: &Slot) {
    let mut guard = slot.lock().unwrap();
    if let Some(mut child) = guard.take() {
        drop(child.stdin.take());
        if !matches!(child.wait_timeout(Duration::from_secs(2)), Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
