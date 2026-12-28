//! Guest 内的上下文管理。PID 1 只保管进程及有界回包，用户代码永远在自己的解释器中运行。
use crate::util::{error, str_field, valid_context_id};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const MAX_CONTEXTS: usize = 16;
const MAX_BYTES: u64 = 1024 * 1024;

struct Interpreter {
    child: Child,
    pipe: UnixStream,
}

impl Interpreter {
    fn new(language: &str, cwd: &str) -> io::Result<Self> {
        let (pipe, child_pipe) = UnixStream::pair()?;
        pipe.set_read_timeout(Some(Duration::from_millis(50)))?;
        pipe.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut cmd = Command::new("/bin/opensandbox-interpreter");
        crate::process::new_session(&mut cmd);
        let child = cmd
            .current_dir(cwd)
            .arg(language)
            .stdin(OwnedFd::from(child_pipe))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Self { child, pipe })
    }
}

impl Drop for Interpreter {
    fn drop(&mut self) {
        // 上下文重启只回收本会话，保留工作盘以及其他上下文的资源。
        crate::process::stop_session(self.child.id(), libc::SIGKILL);
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Run {
    events: Vec<Value>,
    cancelled: bool,
    failed: bool,
    lost: bool,
    cwd: Option<String>,
    finished: Option<Instant>,
    duration_ms: u64,
}

type Task = Arc<Mutex<Run>>;

impl Run {
    fn push(&mut self, event: Value) {
        if event["type"] == "error" {
            self.failed = true;
        }
        // print 的内容与换行可能来自两次 write，合并相邻片段，同时保留双路交错顺序。
        if matches!(event["type"].as_str(), Some("stdout" | "stderr")) {
            if let Some(prev) = self
                .events
                .last_mut()
                .filter(|v| v["type"] == event["type"])
            {
                if let Value::String(text) = &mut prev["text"] {
                    if text.len() < 4096 {
                        text.push_str(event["text"].as_str().unwrap_or_default());
                        return;
                    }
                }
            }
        }
        self.events.push(event);
    }

    fn take(&mut self) -> Value {
        json!({"events":std::mem::take(&mut self.events),"done":self.finished.is_some(),"failed":self.failed,"duration_ms":self.duration_ms})
    }
}

struct Context {
    initial_cwd: String,
    language: &'static str,
    count: u64,
    child: Option<Interpreter>,
    current: Option<(String, Task)>,
}

impl Context {
    fn new(language: &'static str, cwd: &str) -> Result<Self, i32> {
        // 在 Guest 内解析目录，避免把管控进程所在机器的路径带进沙箱。
        let dir = std::fs::canonicalize(cwd).map_err(|_| 400)?;
        if !dir.starts_with("/home/user") || !dir.is_dir() {
            return Err(400);
        }
        let cwd = dir.to_str().ok_or(400)?;
        Ok(Self {
            initial_cwd: cwd.to_owned(),
            language,
            count: 0,
            child: None,
            current: None,
        })
    }
    fn interpreter(&mut self) -> Result<&mut Interpreter, i32> {
        // 仅登记默认上下文，不让纯命令沙箱为未使用的 Python 启动、计费和保存进程。
        // 第一次运行后仍持有同一个子进程，直到明确重启或删除上下文。
        if self.child.is_none() {
            self.child = Some(Interpreter::new(self.language, &self.initial_cwd).map_err(|_| 429)?);
        }
        Ok(self.child.as_mut().unwrap())
    }
    fn active(&self) -> Option<&str> {
        self.current.as_ref().and_then(|(id, task)| {
            task.lock()
                .unwrap()
                .finished
                .is_none()
                .then_some(id.as_str())
        })
    }
    fn cwd(&self) -> Option<String> {
        self.current
            .as_ref()
            .and_then(|(_, task)| task.lock().unwrap().cwd.clone())
            .or_else(|| Some(self.initial_cwd.clone()))
    }
    fn lost(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|(_, task)| task.lock().unwrap().lost)
    }
}

fn language(req: &Value) -> Result<(&'static str, &'static str), i32> {
    match str_field(req, "language").unwrap_or("python") {
        "python" | "python3" => Ok(("python", "default")),
        "javascript" | "js" => Ok(("javascript", "default-js")),
        "typescript" | "ts" => Ok(("typescript", "default-ts")),
        "bash" => Ok(("bash", "default-bash")),
        _ => Err(400),
    }
}

#[derive(Default)]
pub struct Registry {
    contexts: BTreeMap<String, Context>,
    next: u64,
    jobs: HashMap<String, Task>,
}

impl Registry {
    pub fn new() -> Result<Self, i32> {
        let mut registry = Self::default();
        registry
            .contexts
            .insert("default".into(), Context::new("python", "/home/user")?);
        Ok(registry)
    }
    pub fn busy(&self) -> bool {
        self.contexts.values().any(|c| c.active().is_some())
    }
    pub fn handle(&mut self, req: &Value) -> Value {
        self.dispatch(req)
            .unwrap_or_else(|code| json!({"error":code}))
    }

    fn dispatch(&mut self, req: &Value) -> Result<Value, i32> {
        let op = str_field(req, "op").ok_or(400)?;
        let id = str_field(req, "context_id").or_else(|| str_field(req, "id"));
        if id.is_some_and(|id| !valid_context_id(id)) {
            return Err(400);
        }
        match op {
            "create_context" => {
                let (language, _) = language(req)?;
                self.next += 1;
                let generated = format!("ctx-{}", self.next);
                let id = id.unwrap_or(&generated);
                if self.contexts.contains_key(id)
                    || matches!(id, "default-js" | "default-ts" | "default-bash")
                {
                    return Err(409);
                }
                if self.contexts.len() >= MAX_CONTEXTS {
                    return Err(429);
                }
                let mut ctx =
                    Context::new(language, str_field(req, "cwd").unwrap_or("/home/user"))?;
                ctx.interpreter()?;
                let response = json!({"context_id":id,"language":language,"cwd":ctx.initial_cwd});
                self.contexts.insert(id.into(), ctx);
                Ok(response)
            }
            "restart_context" | "remove_context" => {
                let id = id.ok_or(400)?;
                let ctx = self.contexts.get(id).ok_or(404)?;
                if ctx.active().is_some() {
                    return Err(409);
                }
                if op == "remove_context" {
                    if matches!(id, "default" | "default-js" | "default-ts" | "default-bash") {
                        return Err(403);
                    }
                    self.contexts.remove(id);
                    return Ok(json!({}));
                }
                let language = ctx.language;
                let mut fresh = Context::new(language, &ctx.initial_cwd)?;
                if ctx.child.is_some() {
                    fresh.interpreter()?;
                }
                self.contexts.insert(id.into(), fresh);
                Ok(json!({"context_id":id,"language":language}))
            }
            "contexts" => {
                let contexts = self.contexts.iter().map(|(id,ctx)| {
                    let active = ctx.active();
                    let state = if active.is_some() {
                        "running"
                    } else if ctx.lost() {
                        "interrupted"
                    } else {
                        "idle"
                    };
                    json!({"id":id,"language":ctx.language,"execution_count":ctx.count,"execution_id":active,"state":state,"cwd":ctx.cwd()})
                }).collect::<Vec<_>>();
                Ok(json!({"contexts":contexts}))
            }
            "code" => self.run(req, id),
            "code_poll" => {
                let rid = str_field(req, "execution_id").ok_or(400)?;
                let task = self.jobs.get(rid).ok_or(404)?;
                let result = task.lock().unwrap().take();
                if result["done"] == true {
                    self.jobs.remove(rid);
                }
                Ok(result)
            }
            "code_cancel" => {
                // 同一上下文可能已经开始下一轮，迟到的取消只能匹配提交时的请求号。
                let ctx = self.contexts.get(id.ok_or(400)?).ok_or(404)?;
                let (running, task) = ctx.current.as_ref().ok_or(409)?;
                if Some(running.as_str()) != str_field(req, "execution_id") {
                    return Err(409);
                }
                // HTTP body 已关闭时不会再有读取者。主动取消仍保留终帧给在线的 SDK。
                if req["abandon"] == true {
                    self.jobs.remove(running);
                }
                let mut run = task.lock().unwrap();
                if run.finished.is_some() {
                    return Err(409);
                }
                run.cancelled = true;
                Ok(json!({"cancelled":true}))
            }
            _ => Err(400),
        }
    }

    fn run(&mut self, req: &Value, explicit: Option<&str>) -> Result<Value, i32> {
        let (language, default) = language(req)?;
        let id = explicit.unwrap_or(default);
        let seconds = req["seconds"].as_f64().unwrap_or(15.);
        if !(seconds > 0. && seconds <= 600.)
            || str_field(req, "code").is_none_or(|c| c.len() > 65536)
        {
            return Err(400);
        }
        if explicit.is_none() && !self.contexts.contains_key(id) {
            if self.contexts.len() >= MAX_CONTEXTS {
                return Err(429);
            }
            self.contexts
                .insert(id.into(), Context::new(language, "/home/user")?);
        }
        let ctx = self.contexts.get_mut(id).ok_or(404)?;
        if ctx.language == "bash" && str_field(req, "code").is_some_and(|code| code.contains('\0'))
        {
            return Err(400);
        }
        if ctx.active().is_some() || ctx.lost() {
            return Err(409);
        }
        let rid = str_field(req, "execution_id");
        self.jobs.retain(|_, task| {
            task.lock()
                .unwrap()
                .finished
                .is_none_or(|t| t.elapsed() < Duration::from_secs(60))
        });
        if let Some(rid) = rid {
            if self.jobs.contains_key(rid) {
                return Err(409);
            }
            if self.jobs.len() >= MAX_CONTEXTS * 2 {
                return Err(429);
            }
        }
        let child = ctx.interpreter()?;
        let mut pipe = child.pipe.try_clone().map_err(|_| 502)?;
        let pid = child.child.id();
        let signal = match ctx.language {
            "python" => Some(libc::SIGALRM),
            // Bash 在任意外部命令中都可能阻塞。取消时结束整个独立进程组，禁止继续执行余下命令。
            "bash" => None,
            _ => Some(libc::SIGUSR1),
        };
        let trace = Task::default();
        trace.lock().unwrap().cwd = ctx.cwd();
        let task = trace.clone();
        let request = req.to_string();
        let execute = move || {
            let started = Instant::now();
            let end = started + Duration::from_secs_f64(seconds);
            let result =
                writeln!(pipe, "{request}").and_then(|_| collect(&task, pipe, pid, signal, end));
            let mut out = task.lock().unwrap();
            if result.is_err() {
                // 客体阻塞在原生代码或替换了信号处理器时，不能堵住 PID 1 和其他上下文。
                crate::process::stop_session(pid, libc::SIGKILL);
                out.lost = true;
                let name = if out.cancelled {
                    "CancelledError"
                } else if Instant::now() >= end {
                    "TimeoutError"
                } else {
                    "InterpreterError"
                };
                out.push(error(
                    name,
                    "interpreter stopped; restart this context to continue",
                ));
            } else if out.cancelled {
                out.push(error("CancelledError", "execution cancelled"));
            }
            out.duration_ms = started.elapsed().as_millis() as u64;
            out.finished = Some(Instant::now());
        };
        let count = ctx.count + 1;
        if let Some(rid) = rid {
            thread::Builder::new().spawn(execute).map_err(|_| 429)?;
            ctx.current = Some((rid.to_owned(), trace.clone()));
            self.jobs.insert(rid.to_owned(), trace);
            ctx.count = count;
            Ok(json!({"context_id":id, "execution_count":count}))
        } else {
            // 控制台、镜像验收仍用同步 RPC，与 SDK 共享完全相同的命名空间和执行限制。
            ctx.count = count;
            trace
                .lock()
                .unwrap()
                .push(json!({"type":"number_of_executions","execution_count":count}));
            execute();
            ctx.current = Some((String::new(), trace.clone()));
            let reply = trace.lock().unwrap().take();
            Ok(reply)
        }
    }
}

fn collect(
    task: &Task,
    pipe: UnixStream,
    pid: u32,
    signal: Option<i32>,
    end: Instant,
) -> io::Result<()> {
    let mut input = BufReader::new(pipe).take(MAX_BYTES);
    let mut frame = Vec::new();
    let mut ready = false;
    let mut sent = None;
    loop {
        let now = Instant::now();
        if signal.is_none() && now >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(until) = sent {
            if now >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
        } else if now >= end + Duration::from_millis(350) {
            return Err(io::ErrorKind::TimedOut.into());
        } else if (ready || signal.is_none()) && task.lock().unwrap().cancelled {
            let signal = signal.ok_or(io::ErrorKind::Interrupted)?;
            unsafe {
                libc::kill(pid as i32, signal);
            }
            sent = Some(now + Duration::from_millis(350));
        }
        match input.read_until(b'\n', &mut frame) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
        let event: Value = serde_json::from_slice(&frame)?;
        frame.clear();
        match str_field(&event, "type") {
            Some("ready") => ready = true,
            Some("done") => {
                // exit 或 exec 结束了本次 Shell，只有显式重启才会创建新进程。
                let mut run = task.lock().unwrap();
                if event["ended"] == true {
                    crate::process::stop_session(pid, libc::SIGKILL);
                    run.lost = true;
                }
                if let Some(cwd) = event["cwd"].as_str() {
                    run.cwd = Some(cwd.to_owned());
                }
                return Ok(());
            }
            Some("stdout" | "stderr" | "result" | "error") => {
                let mut trace = task.lock().unwrap();
                if !trace.cancelled {
                    trace.push(event);
                }
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}
