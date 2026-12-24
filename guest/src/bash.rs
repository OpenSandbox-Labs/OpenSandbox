//! 非 PTY Bash 运行在当前 gVisor 的解释器进程组里。只有显式创建或重启上下文才会启动新的 Shell。
use crate::{interpreter, util::OUTPUT};
use serde_json::{json, Value};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
        unix::process::ExitStatusExt,
    },
    process::{Child, Command},
};

// 独立的双向控制管道只传入 NUL 结尾的代码、返回三位退出码。用户输出不参与分帧。
// 执行时关闭控制输入，上一轮退出值通过子 Shell 恢复到 $?。后台作业排空后再进入下一轮。
const DRIVER: &str = r#"
__opensandbox_last=0
while IFS= builtin read -r -d '' __opensandbox_line; do
    (builtin exit "$__opensandbox_last")
    builtin eval -- "$__opensandbox_line" 0<&-
    __opensandbox_last=$?
    builtin wait
    builtin printf '%03d' "$__opensandbox_last" >&0
done
"#;

pub struct Session {
    child: Child,
    control: UnixStream,
    streams: [UnixStream; 2],
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// 每次调用传入的 envs 只作用于本次 eval。用户在命令里主动 export 的其他变量继续保留。
fn input(req: &Value) -> io::Result<String> {
    let code = req["code"].as_str().unwrap_or_default();
    let mut line = String::new();
    if let Some(env) = req["env_vars"].as_object() {
        for (key, value) in env {
            if !key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            line.push_str(&format!(
                "{key}={} ",
                quote(value.as_str().unwrap_or_default())
            ));
        }
    }
    if line.is_empty() {
        line.push_str(code);
    } else {
        line.push_str("builtin eval -- ");
        line.push_str(&quote(code));
    }
    if line.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    line.push('\0');
    Ok(line)
}

impl Session {
    pub fn new() -> io::Result<Self> {
        let (control, stdin) = UnixStream::pair()?;
        let (out, stdout) = UnixStream::pair()?;
        let (err, stderr) = UnixStream::pair()?;
        out.set_nonblocking(true)?;
        err.set_nonblocking(true)?;
        let child = Command::new("/bin/bash")
            .args(["--noprofile", "--norc", "-c", DRIVER])
            .stdin(OwnedFd::from(stdin))
            .stdout(OwnedFd::from(stdout))
            .stderr(OwnedFd::from(stderr))
            .spawn()?;
        Ok(Self {
            child,
            control,
            streams: [out, err],
        })
    }

    pub fn execute(&mut self, req: &Value) -> io::Result<Value> {
        let line = input(req)?;
        self.control.write_all(line.as_bytes())?;
        interpreter::event(json!({"type":"ready"}));
        let mut handles =
            [&self.control, &self.streams[0], &self.streams[1]].map(|s| libc::pollfd {
                fd: s.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        let mut partial = [Vec::new(), Vec::new()];
        let mut size = 0;
        let mut replaced = false;
        let (code, ended) = loop {
            // exec 替换 Bash 时控制管道会先关闭，实际程序可能还在输出。只在这时轮询子进程退出状态。
            let timeout = if replaced { 25 } else { -1 };
            if unsafe { libc::poll(handles.as_mut_ptr(), handles.len() as _, timeout) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            let mut status = None;
            if handles[0].revents != 0 {
                let mut bytes = [0; 3];
                match self.control.read_exact(&mut bytes) {
                    Ok(()) => {
                        let code = String::from_utf8_lossy(&bytes)
                            .parse::<i32>()
                            .map_err(|_| io::ErrorKind::InvalidData)?;
                        status = Some(code);
                    }
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        replaced = true;
                        handles[0].fd = -1;
                    }
                    Err(e) => return Err(e),
                }
            }
            if replaced {
                status = self.child.try_wait()?.map(|exit| {
                    exit.code()
                        .unwrap_or_else(|| 128 + exit.signal().unwrap_or(0))
                });
            }
            // 读到完成信号后仍要排空两路管道中的尾帧。
            let done = status.is_some();
            for (i, stream) in self.streams.iter_mut().enumerate() {
                let mut bytes = [0u8; 8192];
                loop {
                    let n = match stream.read(&mut bytes) {
                        Ok(0) => {
                            handles[i + 1].fd = -1;
                            break;
                        }
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => return Err(e),
                    };
                    let retained = n.min(OUTPUT.saturating_sub(size));
                    partial[i].extend_from_slice(&bytes[..retained]);
                    if size <= OUTPUT && size + n > OUTPUT {
                        interpreter::event(interpreter::error(
                            "BufferError",
                            "shell output exceeds 64 KiB",
                        ));
                    }
                    size += n;
                    if !done {
                        break;
                    }
                }
                // 单个多字节字符可能横跨两次 read，完整字符到达前保留最后几个字节。
                let buf = &mut partial[i];
                let end = std::str::from_utf8(buf)
                    .err()
                    .filter(|e| !done && e.error_len().is_none())
                    .map_or(buf.len(), |e| e.valid_up_to());
                interpreter::output(i == 1, &String::from_utf8_lossy(&buf[..end]));
                buf.drain(..end);
            }
            if let Some(code) = status {
                break (code, replaced);
            }
        };
        let cwd = std::fs::read_link(format!("/proc/{}/cwd", self.child.id()))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        if size <= OUTPUT {
            interpreter::result(
                json!({"type":"result","is_main_result":true,"text":code.to_string(),
                "json":{"exitCode":code,"cwd":cwd,"ended":ended}}),
            );
        }
        // 即使输出超额，本次 cd 的效果仍然留在进程中，终帧需要独立更新目录。
        Ok(json!({"type":"done","ended":ended,"cwd":cwd}))
    }
}
