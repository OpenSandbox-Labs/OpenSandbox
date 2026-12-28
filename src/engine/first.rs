//! runsc 为每次启动和恢复重新提供标准流。宿主只持有自己的匿名管道，不监听端口。
use super::*;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStdout},
    runtime::Handle,
    time::timeout,
};

type Slot = Arc<tokio::sync::Mutex<Channel>>;
pub(super) type Channels = Arc<Mutex<HashMap<String, Slot>>>;
const MAX_CHANNELS: usize = 128;

pub(super) struct Channel {
    input: ChildStdin,
    output: ChildStdout,
}

impl Channel {
    pub(super) fn take(child: &mut std::process::Child) -> Option<Self> {
        let input = child.stdin.take()?;
        let output = child.stdout.take()?;
        Some(Self {
            input: ChildStdin::from_std(input).ok()?,
            output: ChildStdout::from_std(output).ok()?,
        })
    }

    async fn exchange(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let mut frame = Vec::with_capacity(4 + data.len());
        frame.extend_from_slice(&(data.len() as u32).to_be_bytes());
        frame.extend_from_slice(data);
        self.input.write_all(&frame).await?;
        let size = self.output.read_u32().await?;
        // 客体即使被用户控制也不能决定宿主无限分配内存。
        if u64::from(size) > MAX_REPLY {
            return Err(Fault::worker("客体回包超过上限"));
        }
        let mut reply = vec![0; size as usize];
        self.output.read_exact(&mut reply).await?;
        Ok(reply)
    }
}

impl Engine {
    pub(super) fn can_attach(&self) -> bool {
        Handle::try_current().is_ok()
            && !std::env::var_os("OPENSANDBOX_COMMAND_PRECONNECT").is_some_and(|v| v == "0")
            && self.channels.lock().unwrap().len() < MAX_CHANNELS
    }

    pub(super) fn attach(&self, sid: &str, channel: Channel) {
        // 多个沙箱可能同时启动，接收描述符时仍须在锁内检查总量。
        let mut channels = self.channels.lock().unwrap();
        if channels.len() < MAX_CHANNELS {
            channels.insert(sid.to_owned(), Arc::new(tokio::sync::Mutex::new(channel)));
        }
    }

    pub(super) fn drain_command(&self, sid: &str) {
        self.channels.lock().unwrap().remove(sid);
    }

    pub(super) fn channel_rpc(
        &self,
        sid: &str,
        data: &[u8],
        seconds: u64,
    ) -> Option<Result<Vec<u8>>> {
        if data.len() > 4096 {
            return None;
        }
        let slot = self.channels.lock().unwrap().get(sid)?.clone();
        // 通常已有实例锁。并发访问同一实例时走单次 exec，不能在同一管道交叉写帧。
        let mut channel = slot.try_lock().ok()?;
        let result = Handle::try_current().ok()?.block_on(async {
            timeout(Duration::from_secs(seconds), channel.exchange(data))
                .await
                .unwrap_or_else(|_| Err(Fault::new(504, "deadline", "运行时通信超时")))
        });
        if result.is_err() {
            // 投递后超时或断管绝不重放；旧请求不能关闭恢复后同名实例的新通道。
            let mut map = self.channels.lock().unwrap();
            if map.get(sid).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                map.remove(sid);
            }
        }
        Some(result)
    }
}
