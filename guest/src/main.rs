mod bash;
mod browser;
mod cells;
mod desktop;
mod files;
mod interpreter;
mod javascript;
mod kernel;
mod outbound;
mod port;
mod preview;
mod process;
mod pty;
mod python;
mod util;

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};

use serde_json::{json, Value};

// 抽象 socket 不依赖可写的文件系统，快照恢复后也不会残留旧路径。
const SOCKET: &[u8] = b"opensandbox-kernel";
const REQUEST_LIMIT: usize = 2 * 1024 * 1024;

fn rpc(mut stream: UnixStream, req: &Value) -> Result<Value, &'static str> {
    serde_json::to_writer(&mut stream, req).map_err(|_| "encode")?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|_| "shutdown")?;
    let mut data = Vec::new();
    stream
        .take(REQUEST_LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "read")?;
    if data.len() > REQUEST_LIMIT {
        return Err("large");
    }
    serde_json::from_slice(&data).map_err(|_| "decode")
}

fn connect_kernel(op: &str) -> std::io::Result<UnixStream> {
    let addr = SocketAddr::from_abstract_name(SOCKET)?;
    // PID1 可能还没监听。只在就绪探测连接被拒时短暂重试，避免再启动一次 runsc exec。
    let mut retries = if op == "ping" { 8 } else { 0 };
    loop {
        match UnixStream::connect_addr(&addr) {
            Err(e) if retries > 0 && e.kind() == std::io::ErrorKind::ConnectionRefused => {
                retries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

fn dispatch(req: &Value) -> Value {
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    // 前台命令、文件操作和预览不持有 PID1 状态，放在本次调用进程里完成，
    // 这样长时间命令不会堵住持久上下文服务。
    let local = match op {
        "port_version" => Some(json!({"version": 1})),
        "command" => Some(process::command(req)),
        "read" | "write" | "Stat" | "ListDir" | "MakeDir" | "Remove" | "Move" | "FileInfo"
        | "Find" | "Replace" | "Permissions" | "WatchSnapshot" | "RunFile" => {
            Some(files::dispatch(req))
        }
        "preview" => Some(preview::preview(req)),
        "browser" => Some(browser::request(req)),
        "desktop" => Some(desktop::dispatch(req)),
        _ => None,
    };
    if let Some(reply) = local {
        return reply;
    }
    let Ok(stream) = connect_kernel(op) else {
        return json!({"error":502});
    };
    rpc(stream, req).unwrap_or_else(|kind| {
        let code = if kind == "large" { 413 } else { 502 };
        json!({"error": code})
    })
}

fn client() {
    // 分段上传在服务端校验通过后一次提交。仅此受控标准输入容纳 8 MiB 的 base64，
    // PID1 socket 及输出仍按原 2 MiB 限制，工作目录中不会出现跨请求的分段文件。
    const INPUT_LIMIT: usize = 12 * 1024 * 1024;
    // 进程描述文件损坏或丢失时，runsc 可能重新继承启动能力。读取请求前先拒绝有能力的客户端。
    let uid = unsafe { libc::geteuid() };
    if !matches!(uid, 1000 | browser::BROWSER_UID) || !browser::unprivileged(uid) {
        std::process::exit(1);
    }
    let mut input = Vec::new();
    let read = std::io::stdin()
        .take(INPUT_LIMIT as u64 + 1)
        .read_to_end(&mut input);
    let reply = match read {
        Ok(_) if input.len() > INPUT_LIMIT => json!({"error": 413}),
        Ok(_) => match serde_json::from_slice::<Value>(&input) {
            // 即使进程描述文件错配，也不允许用浏览器身份运行任何用户命令或文件操作。
            Ok(req) if uid == browser::BROWSER_UID && req["op"] != "browser" => {
                json!({"error":403})
            }
            Ok(req) => dispatch(&req),
            Err(_) => json!({"error": 400}),
        },
        Err(_) => json!({"error": 400}),
    };
    let mut stdout = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut stdout, &reply);
    let _ = stdout.write_all(b"\n");
}

mod oci;

fn main() {
    // 解释器是 PID 1 创建的沙箱内部子进程，客户端只负责转发 RPC。
    match std::env::args().nth(1).as_deref() {
        Some("kernel") => {
            oci::start().expect("镜像入口启动失败");
            kernel::serve()
        }

        Some("interpreter") => {
            if std::path::Path::new("/.opensandbox/launch.json").is_file() {
                std::env::set_var("PYTHONHOME", "/.opensandbox");
            }
            if interpreter::serve(&std::env::args().nth(2).unwrap_or_default()).is_err() {
                std::process::exit(1);
            }
        }
        Some("browser-init") => browser::bootstrap(),
        Some("port") => {
            let _ = port::bridge();
        }
        _ => client(),
    }
}
