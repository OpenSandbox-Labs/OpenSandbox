//! 只在 gVisor 内由 PID 1 启动。每个上下文的解释器、文件句柄及动态模块随进程一起做检查点。
use crate::{
    javascript, python,
    util::{millis, OUTPUT},
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    // 用户保留的 stdout 对象不能持有连接；只有当前解释器主线程能向这次执行写帧。
    static EVENTS: RefCell<Option<UnixStream>> = const { RefCell::new(None) };
    static EVENT_BYTES: Cell<usize> = const { Cell::new(0) };
}
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_: i32) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

pub fn event(value: Value) {
    let done = value["type"] == "done";
    let mut data = serde_json::to_vec(&value).unwrap();
    if !done {
        // 大量小帧和重复 display 一样会占用内存。给错误和终帧留空间，不让超额造成上下文丢失。
        const WIRE_LIMIT: usize = 960 * 1024;
        if EVENT_BYTES.get() > WIRE_LIMIT {
            return;
        }
        let total = EVENT_BYTES.get() + data.len() + 1;
        EVENT_BYTES.set(total);
        if total > WIRE_LIMIT {
            data = serde_json::to_vec(&error("BufferError", "cell event stream exceeds 960 KiB"))
                .unwrap();
        }
    }
    data.push(b'\n');
    EVENTS.with(|pipe| {
        if let Some(pipe) = pipe.borrow_mut().as_mut() {
            let _ = pipe.write_all(&data);
        }
    });
}

pub fn output(stderr: bool, text: &str) {
    if !text.is_empty() {
        let kind = if stderr { "stderr" } else { "stdout" };
        event(json!({"type":kind, "text":text,"timestamp":millis()}));
    }
}
pub fn error(name: &str, message: &str) -> Value {
    json!({"type":"error","name":name,"value":message,"traceback":format!("{name}: {message}")})
}
pub fn result(value: Value) {
    if value.to_string().len() > OUTPUT {
        event(error("BufferError", "cell result exceeds 64 KiB"));
    } else {
        event(value);
    }
}

pub fn serve(language: &str) -> io::Result<()> {
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    // 控制管道不可传给用户启动的子进程，用户的 input() 也不能读到下一次请求。
    let null = std::fs::File::open("/dev/null")?;
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut reader = BufReader::new(socket.try_clone()?);
    EVENTS.with(|pipe| *pipe.borrow_mut() = Some(socket));
    // Python 在单元执行期间安装 SIGALRM，其他时间忽略迟到的取消。JS 在 Boa 让出执行时检查标记。
    unsafe {
        libc::signal(libc::SIGALRM, libc::SIG_IGN);
        libc::signal(libc::SIGUSR1, interrupt as *const () as libc::sighandler_t);
    }
    let mut python = (language == "python")
        .then(python::new_session)
        .transpose()
        .map_err(io::Error::other)?;
    let mut shell = (language == "bash")
        .then(crate::bash::Session::new)
        .transpose()?;
    let mut js = matches!(language, "javascript" | "typescript")
        .then(javascript::new_session)
        .transpose()
        .map_err(io::Error::other)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let req: Value = serde_json::from_str(&line)?;
        let code = req["code"].as_str().unwrap_or_default();
        let seconds = req["seconds"].as_f64().unwrap_or(15.);
        EVENT_BYTES.set(0);
        INTERRUPTED.store(false, Ordering::Relaxed);
        if let Some(session) = python.as_mut() {
            let env = req["env_vars"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect::<Vec<_>>();
            python::execute(session, code, seconds, &env);
        }
        if let Some(session) = js.as_mut() {
            event(json!({"type":"ready"}));
            javascript::execute(session, code, seconds, language == "typescript");
        }
        if let Some(shell) = shell.as_mut() {
            let done = shell.execute(&req)?;
            let ended = done["ended"] == true;
            event(done);
            if ended {
                return Ok(());
            }
        } else {
            event(json!({"type":"done","cwd":std::env::current_dir().ok()}));
        }
    }
}
