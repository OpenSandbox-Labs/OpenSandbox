use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::pty;
use crate::util::{OUTPUT, b64, f64_field, i64_field, str_field, u64_field, unb64};

const HOME: &str = "/home/user";
const MAX_PROCESSES: usize = 64;
const RUNNING: i32 = i32::MIN;
const TAIL_BYTES: usize = 512 * 1024;
const LOG_CHUNK: usize = 128 * 1024;
const EXIT_RETENTION: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct StreamBuf {
    data: VecDeque<u8>,
    base: u64,
    done: bool,
    truncated: bool,
}

enum Input {
    Pipe(ChildStdin),
    Pty(Arc<Mutex<File>>),
}

#[derive(Clone, Copy)]
struct Finished {
    at: Instant,
    signal: Option<i32>,
    timed_out: bool,
}

struct Proc {
    pid: u32,
    config: Value,
    background: bool,
    stdin: Option<Input>,
    out: Arc<Mutex<StreamBuf>>,
    err: Arc<Mutex<StreamBuf>>,

    exit: Arc<AtomicI32>,
    finished: Arc<Mutex<Option<Finished>>>,
    requested_signal: Option<i32>,
}

#[derive(Default)]
pub struct Registry {
    items: HashMap<u32, Proc>,
}

fn request_env(req: &Value) -> Result<Vec<(String, String)>, i32> {
    let mut values = Vec::new();
    if let Some(object) = req.get("env").and_then(Value::as_object) {
        for (key, value) in object {
            let text = value.as_str().ok_or(400)?;
            values.push((key.clone(), text.to_string()));
        }
    }
    Ok(values)
}

fn request_argv(req: &Value) -> Result<Vec<String>, i32> {
    let values = req.get("argv").and_then(Value::as_array).ok_or(400)?;
    if values.is_empty() {
        return Err(400);
    }
    values
        .iter()
        .map(|value| value.as_str().map(str::to_string).ok_or(400))
        .collect()
}

fn kill_group(pid: u32, signal: i32) {
    if pid > 1 {
        unsafe {
            libc::kill(-(pid as i32), signal);
        }
    }
}

// gVisor 的某些版本不在 PTY master 暴露前台组，按本 Guest 内的会话 ID 确认归属。
fn session_tasks(sid: u32) -> impl Iterator<Item = (u32, u32, bool)> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(move |entry| {
            let pid = entry.file_name().to_string_lossy().parse::<u32>().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let (_, fields) = stat.rsplit_once(") ")?;
            let mut it = fields.split_ascii_whitespace();
            let state = it.next()?;
            let group = it.nth(1)?.parse::<u32>().ok()?;
            let session = it.next()?.parse::<u32>().ok()?;
            (session == sid && state != "Z").then_some((pid, group, state == "R"))
        })
}
pub(super) fn stop_session(pid: u32, signal: i32) {
    let groups = session_tasks(pid)
        .map(|(_, group, _)| group)
        .filter(|g| *g != pid)
        .collect::<std::collections::BTreeSet<_>>();
    for group in groups {
        kill_group(group, signal);
    }
    kill_group(pid, signal);
}

// Guest 的输入和控制共用处理线程。读端不消费时应返回背压，避免阻塞后续停止命令。
fn bounded_write<W: Write + AsRawFd>(writer: &mut W, mut data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let fd = writer.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let until = Instant::now() + Duration::from_millis(200);
    let result = loop {
        match writer.write(data) {
            Ok(0) => break Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                data = &data[n..];
                if data.is_empty() {
                    break Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
        if Instant::now() >= until {
            break Err(std::io::ErrorKind::TimedOut.into());
        }
    };
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    result
}

fn spawn_error(err: std::io::Error) -> i32 {
    match err.raw_os_error() {
        Some(libc::ENOENT) => 404,
        Some(libc::ENOSPC) | Some(libc::EDQUOT) => 507,
        Some(libc::EACCES) | Some(libc::EPERM) => 403,
        _ => 403,
    }
}

fn build_base(req: &Value) -> Result<Command, i32> {
    let argv = request_argv(req)?;
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command.current_dir(str_field(req, "cwd").unwrap_or(HOME));
    command.env_clear();
    command.envs(std::env::vars_os());
    command.envs(request_env(req)?);
    Ok(command)
}

pub(super) fn new_session(command: &mut Command) {
    // 每条命令和解释器独立建会话。即使 Bash 用 set -m 拆出后台进程组，取消仍只回收该会话。
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn build(req: &Value) -> Result<Command, i32> {
    let mut command = build_base(req)?;
    new_session(&mut command);
    Ok(command)
}

fn read_stream<R: Read>(mut reader: R, buffer: Arc<Mutex<StreamBuf>>, pid: u32) {
    let mut chunk = [0u8; 8192];
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut state = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let room = OUTPUT - state.data.len();
        state.data.extend(&chunk[..count.min(room)]);
        if count > room {
            // 同步响应只允许固定大小。刚好填满缓冲区时仍须等待 EOF。
            if !state.truncated {
                state.truncated = true;
                kill_group(pid, libc::SIGKILL);
            }
        }
    }
    let mut state = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.done = true;
}

fn read_tail<R: Read>(mut reader: R, buffer: Arc<Mutex<StreamBuf>>) {
    let mut chunk = [0u8; 8192];
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            // PTY master 的读写描述符共享 O_NONBLOCK，输入结束后会恢复阻塞模式。
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            // Linux 在 slave 全部关闭后常以 EIO 代替 EOF；这表示终端结束。
            Err(err) if err.raw_os_error() == Some(libc::EIO) => break,
            Err(_) => break,
        };
        let mut state = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 交互会话可能持续数小时，采用固定容量的尾部窗口。绝对偏移不会因淘汰而复用。
        let lost = (state.data.len() + count).saturating_sub(TAIL_BYTES);
        state.data.drain(..lost);
        state.base += lost as u64;
        state.data.extend(&chunk[..count]);
    }
    let mut state = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.done = true;
}

fn pty_size(req: &Value) -> Result<Option<(u16, u16)>, i32> {
    let value = match req.get("pty") {
        None => return Ok(None),
        Some(value) if value.is_null() => return Ok(None),
        Some(value) => value,
    };
    if !value.is_object() {
        return Err(400);
    }
    let rows = match value.get("rows") {
        None => 24,
        Some(rows) => rows.as_u64().ok_or(400)?,
    };
    let cols = match value.get("cols") {
        None => 80,
        Some(cols) => cols.as_u64().ok_or(400)?,
    };
    if rows == 0 || cols == 0 || rows > 1000 || cols > 1000 {
        return Err(400);
    }
    Ok(Some((rows as u16, cols as u16)))
}

fn byte_offset(req: &Value, key: &str) -> Result<u64, i32> {
    match req.get(key) {
        None => Ok(0),
        Some(value) => value.as_u64().ok_or(400),
    }
}

fn log_window(buffer: &Arc<Mutex<StreamBuf>>, offset: u64) -> (Vec<u8>, u64, bool, bool) {
    let state = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let start = (offset.saturating_sub(state.base)).min(state.data.len() as u64) as usize;
    let end = (start + LOG_CHUNK).min(state.data.len());
    (
        state.data.range(start..end).copied().collect(),
        state.base + end as u64,
        state.truncated || offset < state.base,
        state.done && end == state.data.len(),
    )
}

// 只在首帧已有的等待预算内等管道关闭。短命令可省掉两个读线程，输出较大或
// 后代仍持有管道时则交给原来的后台读取逻辑，继续使用同一个日志游标。
fn start_tail<R: Read + AsRawFd + Send + 'static>(
    mut reader: R,
    buffer: Arc<Mutex<StreamBuf>>,
    first: Option<Instant>,
) {
    if let Some(until) = first {
        let mut fd = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: 0,
            revents: 0,
        };
        let ms = until.saturating_duration_since(Instant::now()).as_millis() as i32;
        if unsafe { libc::poll(&mut fd, 1, ms) } == 1
            && fd.revents & libc::POLLHUP != 0
            && unsafe { libc::fcntl(fd.fd, libc::F_SETFL, libc::O_NONBLOCK) } == 0
        {
            // 读者只处理新建的匿名管道。即便其他进程重新打开写端，也不能阻塞 PID 1。
            let mut bytes = Vec::new();
            let eof =
                reader.by_ref().take(8192).read_to_end(&mut bytes).is_ok() && bytes.len() < 8192;
            let mut state = buffer.lock().unwrap_or_else(|p| p.into_inner());
            state.data.extend(bytes);
            if eof {
                state.done = true;
                return;
            }
            unsafe {
                libc::fcntl(fd.fd, libc::F_SETFL, 0);
            }
        }
    }
    thread::spawn(move || read_tail(reader, buffer));
}

fn watch(
    mut child: Child,
    exit: Arc<AtomicI32>,
    finished: Arc<Mutex<Option<Finished>>>,
    out: Arc<Mutex<StreamBuf>>,
    err: Arc<Mutex<StreamBuf>>,
    req: &Value,
) {
    let limit = if req["limitExecution"] == true {
        f64_field(req, "seconds").filter(|s| (0.0..=604800.).contains(s))
    } else {
        None
    };
    let deadline = limit.map(|seconds| Instant::now() + Duration::from_secs_f64(seconds));
    // 标准输出、错误输出及退出码共用最多 10ms，长任务的原始执行期限不变。
    let first =
        (req["firstChunk"] == true && req["pty"].is_null() && req["stdin"] != true).then(|| {
            let end = Instant::now() + Duration::from_millis(10);
            deadline.map_or(end, |d| d.min(end))
        });
    if let Some(reader) = child.stdout.take() {
        start_tail(reader, Arc::clone(&out), first);
    }
    if let Some(reader) = child.stderr.take() {
        start_tail(reader, Arc::clone(&err), first);
    }
    if let Some(until) = first.filter(|_| is_done(&out) && is_done(&err)) {
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                *finished.lock().unwrap_or_else(|e| e.into_inner()) = Some(Finished {
                    at: Instant::now(),
                    signal: status.signal(),
                    timed_out: false,
                });
                exit.store(exit_value(status), Ordering::Release);
                return;
            }
            if Instant::now() >= until {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    thread::spawn(move || {
        let mut signal = None;
        let mut timed_out = false;
        let mut status_code = |status: std::process::ExitStatus| {
            signal = status.signal();
            exit_value(status)
        };
        // 执行期限属于创建命令的请求，由 guest 负责。重连、浏览器断线或 API 重启不会改变它。
        let code = if let Some(deadline) = deadline {
            let mut status = None;
            // 短命令尽量在首帧携带退出码。长任务回到原轮询间隔，避免持续空转。
            let mut delay = Duration::from_millis(1);
            loop {
                if status.is_none() {
                    match child.try_wait() {
                        Ok(value) => status = value,
                        Err(_) => break 125,
                    }
                }
                // 组长可能先于后台子进程退出。确认双路 EOF 前保留原执行期限与停止权。
                if let Some(code) = status.filter(|_| is_done(&out) && is_done(&err)) {
                    break status_code(code);
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    stop_session(child.id(), libc::SIGKILL);
                    let _ = child.wait();
                    break 124;
                }
                thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
                delay = (delay * 2).min(Duration::from_millis(25));
            }
        } else {
            child.wait().map(status_code).unwrap_or(125)
        };
        // 先记录实际退出原因再发布退出码。程序主动返回 124 或 137 并不表示平台超时或取消。
        *finished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Finished {
            at: Instant::now(),
            signal,
            timed_out,
        });
        exit.store(code, Ordering::Release);
    });
}

fn is_done(buffer: &Arc<Mutex<StreamBuf>>) -> bool {
    buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .done
}

fn truncated(buffer: &Arc<Mutex<StreamBuf>>) -> bool {
    buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .truncated
}

fn snapshot(buffer: &Arc<Mutex<StreamBuf>>) -> Vec<u8> {
    buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .data
        .iter()
        .copied()
        .collect()
}

fn exit_value(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

pub fn command(req: &Value) -> Value {
    let seconds = f64_field(req, "seconds").unwrap_or(10.0);
    if !(0.0 < seconds && seconds <= 600.0) {
        return json!({"error": 400});
    }
    let mut child = match build(req).and_then(|mut command| {
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.spawn().map_err(spawn_error)
    }) {
        Ok(child) => child,
        Err(code) => return json!({"error": code}),
    };
    let pid = child.id();
    let out = Arc::new(Mutex::new(StreamBuf::default()));
    let err = Arc::new(Mutex::new(StreamBuf::default()));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = stdout.map(|reader| {
        let buffer = Arc::clone(&out);
        thread::spawn(move || read_stream(reader, buffer, pid))
    });
    let err_thread = stderr.map(|reader| {
        let buffer = Arc::clone(&err);
        thread::spawn(move || read_stream(reader, buffer, pid))
    });

    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(value)) => {
                status = Some(value);
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    if timed_out || truncated(&out) || truncated(&err) {
        kill_group(pid, libc::SIGKILL);
    }
    if status.is_none() {
        status = child.wait().ok();
    }

    // 子进程已退出但后台后代仍持有管道时，继续等到原 deadline 再清理。
    while !is_done(&out) || !is_done(&err) {
        if Instant::now() >= deadline {
            timed_out = true;
            kill_group(pid, libc::SIGKILL);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    if is_done(&out) {
        if let Some(handle) = out_thread {
            let _ = handle.join();
        }
    }
    if is_done(&err) {
        if let Some(handle) = err_thread {
            let _ = handle.join();
        }
    }

    let limited = truncated(&out) || truncated(&err);
    // 124、125 也可能是程序主动返回的值，只用实际触发的执行限制覆盖诊断信息。
    let (rc, cause) = if limited {
        (125, "output_limit")
    } else if timed_out {
        (124, "timeout")
    } else if let Some(exit) = status {
        (
            exit_value(exit),
            if exit.signal().is_some() {
                "signal"
            } else {
                "exit"
            },
        )
    } else {
        (125, "unknown")
    };
    let mut stdout = snapshot(&out);
    let mut stderr = snapshot(&err);
    if limited {
        stderr = b"output limit exceeded".to_vec();
    } else if timed_out {
        stderr = b"deadline exceeded".to_vec();
    }
    if stdout.len() > OUTPUT {
        stdout.truncate(OUTPUT);
    }
    if stderr.len() > OUTPUT {
        stderr.truncate(OUTPUT);
    }
    json!({
        "pid": pid,
        "exitCode": rc,
        "exitCause": cause,
        "truncated": limited,
        "stdout": b64(&stdout),
        "stderr": b64(&stderr),
    })
}

impl Proc {
    fn completed_at(&self) -> Option<Instant> {
        if !is_done(&self.out) || !is_done(&self.err) {
            return None;
        }
        self.finished
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .map(|f| f.at)
    }

    fn working(&self) -> bool {
        if self.exit.load(Ordering::Acquire) != RUNNING {
            return (self.background || matches!(self.stdin, Some(Input::Pty(_))))
                && self.completed_at().is_none();
        }
        if let Some(Input::Pty(master)) = &self.stdin {
            let fd = master.lock().unwrap_or_else(|p| p.into_inner());
            // bash 等待按键时自己持有前台终端。作业控制把前台切给子进程组时不能空闲暂停。
            let fg = unsafe { libc::tcgetpgrp(fd.as_raw_fd()) };
            if fg > 1 && fg as u32 != self.pid {
                return true;
            }
            return session_tasks(self.pid).any(|(pid, _, running)| pid != self.pid || running);
        }
        self.background
    }
}

impl Registry {
    fn make_room(&mut self) -> bool {
        self.items.retain(|_, p| {
            p.completed_at()
                .is_none_or(|t| t.elapsed() < EXIT_RETENTION)
        });
        if self.items.len() < MAX_PROCESSES {
            return true;
        }
        // 日志由各客户端独立续读，不能依赖某个客户端读完才释放记录。永不挤掉活进程或未收尾的管道。
        let first = self
            .items
            .iter()
            .filter_map(|(pid, p)| p.completed_at().map(|t| (t, *pid)))
            .min();
        if let Some((_, pid)) = first {
            self.items.remove(&pid);
            return true;
        }
        false
    }

    pub fn spawn(&mut self, req: &Value) -> Value {
        let size = match pty_size(req) {
            Ok(size) => size,
            Err(code) => return json!({"error": code}),
        };
        if !self.make_room() {
            return json!({"error":429});
        }
        match size {
            Some((rows, cols)) => self.spawn_pty(req, rows, cols),
            None => {
                let mut started = self.spawn_pipe(req);
                // 读取使用独立游标，不消费重连读者的日志。
                if req["firstChunk"] == true && started["pid"].is_number() {
                    let chunk = self.logs(&started);
                    started["firstChunk"] = chunk;
                }
                started
            }
        }
    }

    fn spawn_pipe(&mut self, req: &Value) -> Value {
        let mut child: Child = match build(req).and_then(|mut command| {
            command.stdin(if req["stdin"] == true {
                Stdio::piped()
            } else {
                Stdio::null()
            });
            command.stdout(Stdio::piped());
            command.stderr(Stdio::piped());
            command.spawn().map_err(spawn_error)
        }) {
            Ok(child) => child,
            Err(code) => return json!({"error": code}),
        };
        let pid = child.id();
        let stdin = child.stdin.take().map(Input::Pipe);
        let out = Arc::new(Mutex::new(StreamBuf::default()));
        let err = Arc::new(Mutex::new(StreamBuf::default()));
        let exit = Arc::new(AtomicI32::new(RUNNING));
        let finished = Arc::new(Mutex::new(None));
        watch(
            child,
            Arc::clone(&exit),
            Arc::clone(&finished),
            out.clone(),
            err.clone(),
            req,
        );
        self.items.insert(
            pid,
            Proc {
                pid,
                config: json!({"cmd":req["argv"][0],"args":req["argv"].as_array().map(|a| &a[1..]),"cwd":req["cwd"]}),
                background: req["service"] != true,
                requested_signal: None,
                stdin,
                out,
                err,
                exit,
                finished,
            },
        );
        json!({"pid": pid})
    }

    fn spawn_pty(&mut self, req: &Value, rows: u16, cols: u16) -> Value {
        let terminal = match pty::open(rows, cols) {
            Ok(terminal) => terminal,
            Err(_) => return json!({"error": 500}),
        };
        let reader = match terminal.master.try_clone() {
            Ok(reader) => reader,
            Err(_) => return json!({"error": 500}),
        };
        let (stdin, stdout, stderr) = match (
            terminal.slave.try_clone(),
            terminal.slave.try_clone(),
            terminal.slave.try_clone(),
        ) {
            (Ok(stdin), Ok(stdout), Ok(stderr)) => (stdin, stdout, stderr),
            _ => return json!({"error": 500}),
        };
        let mut command = match build_base(req) {
            Ok(command) => command,
            Err(code) => return json!({"error": code}),
        };
        command.stdin(Stdio::from(stdin));
        command.stdout(Stdio::from(stdout));
        command.stderr(Stdio::from(stderr));
        // pre_exec 在标准输入已 dup 到 slave 之后运行。setsid 建立新会话，
        // TIOCSCTTY 把该 slave 设为控制终端，bash -i 的作业控制才完整。
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match command.spawn().map_err(spawn_error) {
            Ok(child) => child,
            Err(code) => return json!({"error": code}),
        };
        // 父进程不再持有 slave；输出线程只从 master 读，退出后得到 EIO/EOF。
        drop(terminal.slave);
        let pid = child.id();
        let out = Arc::new(Mutex::new(StreamBuf::default()));
        let err = Arc::new(Mutex::new(StreamBuf {
            done: true,
            ..StreamBuf::default()
        }));
        let buffer = Arc::clone(&out);
        thread::spawn(move || read_tail(reader, buffer));
        let exit = Arc::new(AtomicI32::new(RUNNING));
        let finished = Arc::new(Mutex::new(None));
        watch(
            child,
            Arc::clone(&exit),
            Arc::clone(&finished),
            out.clone(),
            err.clone(),
            req,
        );
        self.items.insert(
            pid,
            Proc {
                pid,
                config: json!({"cmd":req["argv"][0],"args":req["argv"].as_array().map(|a| &a[1..]),"cwd":req["cwd"]}),
                background: false,
                requested_signal: None,
                stdin: Some(Input::Pty(Arc::new(Mutex::new(terminal.master)))),
                out,
                err,
                exit,
                finished,
            },
        );
        json!({"pid": pid})
    }

    fn find(&mut self, req: &Value) -> Result<&mut Proc, i32> {
        let pid = i64_field(req, "pid").ok_or(400)?;
        if pid <= 1 || pid > u32::MAX as i64 {
            return Err(400);
        }
        self.items.get_mut(&(pid as u32)).ok_or(404)
    }

    pub fn signal(&mut self, req: &Value) -> Value {
        let signal = i64_field(req, "signal").unwrap_or(0);
        if signal != libc::SIGTERM as i64 && signal != libc::SIGKILL as i64 {
            return json!({"error": 400});
        }
        let process = match self.find(req) {
            Ok(process) => process,
            Err(code) => return json!({"error": code}),
        };
        if process.completed_at().is_some() {
            return json!({"error":404});
        }
        process.requested_signal = Some(signal as i32);
        stop_session(process.pid, signal as i32);
        json!({"ok": true})
    }

    pub fn input(&mut self, req: &Value) -> Value {
        let data = match str_field(req, "data") {
            Some(text) => match unb64(text) {
                Ok(value) => value,
                Err(code) => return json!({"error": code}),
            },
            None => Vec::new(),
        };
        let close = req.get("close").and_then(Value::as_bool).unwrap_or(false);
        let process = match self.find(req) {
            Ok(process) => process,
            Err(code) => return json!({"error": code}),
        };
        let mut close_pipe = false;
        match process.stdin.as_mut() {
            Some(Input::Pipe(stdin)) => {
                if !data.is_empty() && bounded_write(stdin, &data).is_err() {
                    return json!({"error": 409});
                }
                if stdin.flush().is_err() {
                    return json!({"error": 409});
                }
                close_pipe = close;
            }
            Some(Input::Pty(master)) => {
                let mut writer = master
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !data.is_empty() && bounded_write(&mut *writer, &data).is_err() {
                    return json!({"error": 409});
                }
                // PTY 没有半关闭：用行首 Ctrl-D 表达 EOF，同时保留 master
                // 让输出线程继续把 shell 退出前的尾部数据读完。
                if close && bounded_write(&mut *writer, &[4]).is_err() {
                    return json!({"error": 409});
                }
                if writer.flush().is_err() {
                    return json!({"error": 409});
                }
            }
            None => {
                if !data.is_empty() || close {
                    return json!({"error": 409});
                }
            }
        }
        if close_pipe {
            process.stdin.take();
        }
        json!({"ok": true})
    }

    pub fn resize_pty(&mut self, req: &Value) -> Value {
        let rows = u64_field(req, "rows").unwrap_or(0);
        let cols = u64_field(req, "cols").unwrap_or(0);
        if rows == 0 || cols == 0 || rows > 1000 || cols > 1000 {
            return json!({"error": 400});
        }
        let process = match self.find(req) {
            Ok(process) => process,
            Err(code) => return json!({"error": code}),
        };
        let Some(Input::Pty(master)) = process.stdin.as_ref() else {
            return json!({"error": 409});
        };
        let file = master
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match pty::resize(&file, rows as u16, cols as u16) {
            Ok(()) => json!({"ok": true}),
            Err(_) => json!({"error": 500}),
        }
    }

    pub fn logs(&mut self, req: &Value) -> Value {
        let stdout_offset = match byte_offset(req, "stdoutOffset") {
            Ok(offset) => offset,
            Err(code) => return json!({"error": code}),
        };
        let stderr_offset = match byte_offset(req, "stderrOffset") {
            Ok(offset) => offset,
            Err(code) => return json!({"error": code}),
        };
        let process = match self.find(req) {
            Ok(process) => process,
            Err(code) => return json!({"error": code}),
        };
        // 每个读者独立续读，最后一块数据发完才能声明进程结束。
        let (stdout, next_stdout, out_truncated, out_done) =
            log_window(&process.out, stdout_offset);
        let (stderr, next_stderr, err_truncated, err_done) =
            log_window(&process.err, stderr_offset);
        let exit = process.exit.load(Ordering::Acquire);
        let finished = exit != RUNNING && out_done && err_done;
        let cause = if finished {
            process
                .finished
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .map(|f| {
                    if f.timed_out {
                        "timeout"
                    } else if f.signal.is_some() && f.signal == process.requested_signal {
                        "cancelled"
                    } else if f.signal.is_some() {
                        "signal"
                    } else {
                        "exit"
                    }
                })
        } else {
            None
        };
        json!({
            "pid": process.pid,
            "exitCause": cause,
            "stdout": b64(&stdout),
            "stderr": b64(&stderr),
            "nextStdout": next_stdout,
            "nextStderr": next_stderr,
            "exitCode": if finished { json!(exit) } else { Value::Null },
            "truncated": out_truncated || err_truncated,
            "running": !finished,
        })
    }

    // 模板常驻服务和等待键盘输入的 PTY 不代表 Agent 仍在执行任务。
    pub fn busy(&self) -> Value {
        // 只展示影响空闲判断的 PID 和任务种类，不向观察接口泄露命令或环境变量。
        let jobs:Vec<_>=self.items.values().filter(|p|p.working()).map(|p|json!({
            "pid":p.pid,"kind":if matches!(p.stdin,Some(Input::Pty(_))){"pty"}else{"background"}
        })).collect();
        json!({"busy":!jobs.is_empty(),"jobs":jobs})
    }

    pub fn processes(&self) -> Value {
        let mut values: Vec<Value> = self
            .items
            .values()
            .map(|process| {
                let exit = process.exit.load(Ordering::Acquire);
                let out = process
                    .out
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let err = process
                    .err
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let finished = exit != RUNNING && out.done && err.done;
                json!({
                    "pid": process.pid,
                    "running": !finished,
                    "config":process.config,
                    "pty":matches!(process.stdin.as_ref(),Some(Input::Pty(_))),
                    "exitCode": if finished { json!(exit) } else { Value::Null },
                    "stdoutBytes": out.base+out.data.len() as u64, "stdoutStart":out.base,
                    "stderrBytes": err.data.len(),
                    "truncated": out.base>0 || out.truncated || err.truncated,
                })
            })
            .collect();
        values.sort_by_key(|item| item["pid"].as_u64().unwrap_or(0));
        json!({"processes": values})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, out: &[u8], err: &[u8], exit: i32, done: bool) -> Proc {
        Proc {
            pid,
            config: json!({}),
            background: false,
            stdin: None,
            out: Arc::new(Mutex::new(StreamBuf {
                data: out.to_vec().into(),
                base: 0,
                done,
                truncated: false,
            })),
            err: Arc::new(Mutex::new(StreamBuf {
                data: err.to_vec().into(),
                base: 0,
                done,
                truncated: false,
            })),

            exit: Arc::new(AtomicI32::new(exit)),
            requested_signal: None,
            finished: Arc::new(Mutex::new((exit != RUNNING).then(|| Finished {
                at: Instant::now(),
                signal: None,
                timed_out: false,
            }))),
        }
    }

    #[test]
    fn parses_pty_size_with_defaults_and_bounds() {
        assert_eq!(pty_size(&json!({})), Ok(None));
        assert_eq!(pty_size(&json!({"pty": null})), Ok(None));
        assert_eq!(
            pty_size(&json!({"pty": {"rows": 30, "cols": 100}})),
            Ok(Some((30, 100)))
        );
        assert_eq!(pty_size(&json!({"pty": {}})), Ok(Some((24, 80))));
        assert_eq!(pty_size(&json!({"pty": {"rows": 0}})), Err(400));
        assert_eq!(pty_size(&json!({"pty": {"cols": 1001}})), Err(400));
        assert_eq!(pty_size(&json!({"pty": {"rows": "24"}})), Err(400));
        assert_eq!(pty_size(&json!({"pty": true})), Err(400));
    }

    #[test]
    fn logs_are_repeatable_for_independent_readers() {
        let mut registry = Registry::default();
        registry
            .items
            .insert(7, process(7, b"hello", b"bad", 3, true));
        let request = json!({"op": "logs", "pid": 7, "stdoutOffset": 0, "stderrOffset": 0});
        let first = registry.logs(&request);
        let second = registry.logs(&request);
        assert_eq!(first, second);
        assert_eq!(first["stdout"], b64(b"hello"));
        assert_eq!(first["stderr"], b64(b"bad"));
        assert_eq!(first["nextStdout"], 5);
        assert_eq!(first["nextStderr"], 3);
        assert_eq!(first["exitCode"], 3);
        assert_eq!(first["running"], false);
    }

    #[test]
    fn logs_resume_from_byte_offsets_and_clamp_past_end() {
        let mut registry = Registry::default();
        registry
            .items
            .insert(7, process(7, b"hello", b"bad", 0, true));
        let resumed = registry.logs(&json!({
            "op": "logs", "pid": 7, "stdoutOffset": 2, "stderrOffset": 99
        }));
        assert_eq!(resumed["stdout"], b64(b"llo"));
        assert_eq!(resumed["nextStdout"], 5);
        assert_eq!(resumed["stderr"], "");
        assert_eq!(resumed["nextStderr"], 3);
    }

    #[test]
    fn room_only_evicts_drained_processes() {
        let mut r = Registry::default();
        for i in 1..=MAX_PROCESSES as u32 {
            r.items.insert(i, process(i, b"log", b"", RUNNING, false));
        }
        assert!(!r.make_room());
        r.items.insert(4, process(4, b"log", b"", 0, false));
        assert!(!r.make_room());
        r.items.insert(5, process(5, b"log", b"", 0, true));
        assert!(r.make_room());
        assert!(!r.items.contains_key(&5));
        assert!(r.items.contains_key(&4));
    }

    #[test]
    fn late_terminal_reader_receives_recent_output_then_exit() {
        let p = process(7, b"", b"", 0, true);
        let mut src = vec![b'x'; TAIL_BYTES + 700];
        src.extend_from_slice(b"end");
        read_tail(src.as_slice(), p.out.clone());
        let mut r = Registry::default();
        r.items.insert(7, p);
        let mut at = 0;
        for i in 0..4 {
            let v = r.logs(&json!({"pid":7,"stdoutOffset":at}));
            assert_eq!(v["running"], i < 3);
            assert_eq!(v["truncated"], i == 0);
            at = v["nextStdout"].as_u64().unwrap();
            if i == 3 {
                assert_eq!(at, src.len() as u64);
                assert!(
                    unb64(v["stdout"].as_str().unwrap())
                        .unwrap()
                        .ends_with(b"end")
                );
                assert_eq!(v["exitCode"], 0);
            }
        }
    }

    #[test]
    fn logs_wait_for_stream_closure_before_exit_code() {
        let mut registry = Registry::default();
        registry.items.insert(7, process(7, b"tail", b"", 0, false));
        let reply = registry.logs(&json!({"op": "logs", "pid": 7}));
        assert_eq!(reply["exitCode"], Value::Null);
        assert_eq!(reply["running"], true);
        assert_eq!(reply["stdout"], b64(b"tail"));
    }
}
