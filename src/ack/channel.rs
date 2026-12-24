//! 每个运行中的会话最多持有一条管理流。不同会话并行，同会话已有实例锁，采样只需排队读一次。
use super::*;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read},
    os::fd::OwnedFd,
    os::unix::net::UnixStream,
    process::Child,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

// 8 MiB 分段上传在提交时被编码为一个 base64 写入请求，预留 JSON 包装和换行所需空间。
// 该上限与 opensandbox-guest 受控标准输入一致，各业务入口仍按自己的明文上限校验。
pub(super) const REQUEST_LIMIT: u64 = 12 * MIB;

type Slot = Arc<Mutex<Option<Channel>>>;
static SLOTS: LazyLock<Mutex<HashMap<String, Slot>>> = LazyLock::new(Default::default);

struct Channel {
    child: Child,
    stream: BufReader<UnixStream>,
    opened: Instant,
}

impl Channel {
    fn open(sid: &str) -> Result<Self> {
        let (socket, remote) = UnixStream::pair()?;
        socket.set_read_timeout(Some(Duration::from_secs(115)))?;
        socket.set_write_timeout(Some(Duration::from_secs(20)))?;
        let mut command = Command::new(crate::store::env_or("OPENSANDBOX_KUBECTL", "kubectl"));
        let child = command
            .args([
                "--namespace",
                &crate::pools::executor_namespace()?,
                "--request-timeout=3600s",
                "exec",
                "-i",
                &pod_name(sid),
                "-c",
                "runtime",
                "--",
                "/opensandbox/opensandbox",
                "pod-channel",
            ])
            .stdin(OwnedFd::from(remote.try_clone()?))
            .stdout(OwnedFd::from(remote))
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self {
            child,
            stream: BufReader::new(socket),
            opened: Instant::now(),
        })
    }
    fn available(&mut self) -> bool {
        self.opened.elapsed().as_secs() < 3300 && matches!(self.child.try_wait(), Ok(None))
    }
    fn exchange(&mut self, req: &V) -> Result<Result<V>> {
        let mut buf = serde_json::to_vec(req)?;
        if buf.len() > REQUEST_LIMIT as usize {
            return Err(Fault::bad("请求过大"));
        }
        buf.push(b'\n');
        self.stream
            .get_mut()
            .write_all(&buf)
            .map_err(|_| offline())?;
        buf.clear();
        self.stream
            .by_ref()
            .take(5 * MIB)
            .read_until(b'\n', &mut buf)
            .map_err(|_| offline())?;
        if buf.last() != Some(&b'\n') {
            return Err(offline());
        }
        serde_json::from_slice(&buf).map_err(|_| offline())
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn close(sid: &str) {
    let old = SLOTS.lock().unwrap().remove(sid);
    drop(old);
}

pub(super) fn call(sid: &str, req: &V) -> Result<V> {
    let slot = SLOTS
        .lock()
        .unwrap()
        .entry(sid.to_owned())
        .or_default()
        .clone();
    let mut guard = slot.lock().unwrap();
    if !guard.as_mut().is_some_and(Channel::available) {
        *guard = Some(Channel::open(sid)?);
    }
    match guard.as_mut().unwrap().exchange(req) {
        Ok(reply) => reply,
        Err(err) => {
            // 写入之后若应答丢失，调用方须核对状态。不能因换连接而重复执行代码。
            *guard = None;
            Err(err)
        }
    }
}
