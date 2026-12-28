use std::io::{BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::time::Duration;

use serde_json::{json, Value};

use crate::cells;
use crate::files;
use crate::preview;
use crate::process::{self, Registry};

const SOCKET: &[u8] = b"opensandbox-kernel";
const REQUEST_LIMIT: u64 = 2 * 1024 * 1024;

struct Kernel {
    cells: cells::Registry,
    processes: Registry,
    outbound: bool,
}

impl Kernel {
    fn new() -> Result<Self, i32> {
        Ok(Self {
            cells: cells::Registry::new()?,
            processes: Registry::default(),
            outbound: false,
        })
    }

    fn handle(&mut self, req: &Value) -> Value {
        let op = req.get("op").and_then(Value::as_str).unwrap_or("");
        match op {
            // 仅启动回环监听。是否允许请求及凭证注入始终由 Worker 决定。
            "start_outbound" => {
                if !self.outbound {
                    if crate::outbound::start().is_err() {
                        return json!({"error": 503});
                    }
                    self.outbound = true;
                }
                json!({"ok": true})
            }
            "ping" => json!({"ok": true}),
            "code" | "code_poll" | "code_cancel" | "contexts" | "create_context"
            | "remove_context" | "restart_context" => self.cells.handle(req),
            "spawn" => self.processes.spawn(req),
            "signal" => self.processes.signal(req),
            "input" => self.processes.input(req),
            "resize_pty" => self.processes.resize_pty(req),
            "logs" => self.processes.logs(req),
            "busy" => {
                let busy = self.cells.busy();
                let mut work = self.processes.busy();
                work["code"] = json!(busy);
                work["busy"] = json!(busy || work["busy"] == true);
                work
            }
            "processes" => self.processes.processes(),
            "command" => process::command(req),
            "read" | "write" | "Stat" | "ListDir" | "MakeDir" | "Remove" | "Move" => {
                files::dispatch(req)
            }
            "preview" => preview::preview(req),
            _ => json!({"error": 400}),
        }
    }
}

pub fn serve(pipes: Option<crate::Pipes>) {
    let mut kernel = match Kernel::new() {
        Ok(kernel) => kernel,
        Err(error) => {
            eprintln!("opensandbox-guest: {error}");
            std::process::exit(1);
        }
    };
    // 浏览器分支已完成降权和环境注入，代理仅在普通用户的内核中启动。
    if std::env::var("OPENSANDBOX_OUTBOUND").as_deref() == Ok("1") {
        if let Err(error) = crate::outbound::start() {
            eprintln!("opensandbox-guest: outbound: {error}");
            std::process::exit(1);
        }
        kernel.outbound = true;
    }
    // 先绑定兼容入口，再允许管道应答就绪。长命令和文件操作不占用进程注册表。
    let listener = bind(SOCKET);
    let kernel = std::sync::Arc::new(std::sync::Mutex::new(kernel));
    if let Some(pipes) = pipes {
        let state = kernel.clone();
        std::thread::spawn(move || {
            let _ = crate::serve_channel(pipes, |req| match req["op"].as_str() {
                Some("command" | "read" | "write") => crate::dispatch(req),
                _ => state.lock().unwrap().handle(req),
            });
        });
    }
    accept(listener, SOCKET, |req| kernel.lock().unwrap().handle(req));
}

fn bind(name: &[u8]) -> UnixListener {
    let address = match SocketAddr::from_abstract_name(name) {
        Ok(address) => address,
        Err(_) => std::process::exit(1),
    };
    match UnixListener::bind_addr(&address) {
        Ok(listener) => listener,
        Err(_) => std::process::exit(1),
    }
}
pub fn listen(name: &[u8], handle: impl FnMut(&Value) -> Value) {
    accept(bind(name), name, handle);
}
fn accept(listener: UnixListener, name: &[u8], mut handle: impl FnMut(&Value) -> Value) {
    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        if name != SOCKET && !crate::browser::trusted(&stream) {
            continue;
        }
        // 限制单次请求体，避免同一沙箱内的用户进程向 PID1 灌入无限 JSON。
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        // serde_json 的流解码会逐字节读取。缓冲后每个请求只需少量沙箱系统调用。
        let input = BufReader::new((&mut stream).take(REQUEST_LIMIT));
        let request: Value = match serde_json::from_reader(input) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let reply = handle(&request);
        let mut bytes = match serde_json::to_vec(&reply) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        bytes.push(b'\n');
        let _ = stream.write_all(&bytes);
    }
}
