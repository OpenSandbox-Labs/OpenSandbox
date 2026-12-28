//! 浏览器和私有 CDP 连接只存在于沙箱内的专用非特权进程中，不复用资料目录或端口。
use crate::util::{millis, str_field};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::SocketAddr;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, i32>;
const CHROME: &str = "/opt/browser/chrome-headless-shell";
const DOWNLOADS: &str = "/home/user/downloads";
// 最大视口的无损帧可能超过 2 MiB Guest 回包限制，先完整读取再选择编码，避免截断 CDP 流。
const FRAME_LIMIT: usize = 8 * 1024 * 1024;
const SOCKET: &[u8] = b"opensandbox-browser";
pub const BROWSER_UID: libc::uid_t = 1001;

// 抽象 socket 无文件权限，双向检查内核提供的对端身份，防止普通进程抢占地址或绕过控制租约。
pub fn trusted(stream: &UnixStream) -> bool {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    status == 0 && peer.uid == BROWSER_UID
}

// Linux capability v3 使用两个 32 位掩码组，依次表示 effective、permitted、inheritable。
// ambient 必须同时属于后两项，清掉后无法在 exec 时重新传播。
const CAP_HEADER: [u32; 2] = [0x20080522, 0];
pub fn unprivileged(uid: libc::uid_t) -> bool {
    let mut caps = [u32::MAX; 6];
    let (mut r, mut e, mut s) = (0, 0, 0);
    let status = unsafe { libc::syscall(libc::SYS_capget, CAP_HEADER.as_ptr(), caps.as_mut_ptr()) };
    status == 0
        && caps == [0; 6]
        && unsafe { libc::getresuid(&mut r, &mut e, &mut s) } == 0
        && (r, e, s) == (uid, uid, uid)
}

// 仅在浏览器模板的只读 PID1 引导阶段调用，尚未加载任何用户环境或解释器。
// runsc 检查点会清理 exec 的后代，浏览器服务必须由初始进程派生。
pub fn bootstrap() {
    use std::os::fd::FromRawFd;
    if std::process::id() != 1 || unsafe { libc::fcntl(5, libc::F_GETFD) } < 0 {
        std::process::exit(1);
    }
    let Ok(null) = fs::File::open("/dev/null") else {
        std::process::exit(1)
    };
    if unsafe { libc::dup2(null.as_raw_fd(), 0) } < 0 {
        std::process::exit(1);
    }
    drop(null);
    let Ok((mut wait, mut ready)) = UnixStream::pair() else {
        std::process::exit(1)
    };
    let child = unsafe { libc::fork() };
    if child < 0 {
        std::process::exit(2);
    }
    let uid = if child == 0 { BROWSER_UID } else { 1000 };
    // 父子进程都关闭回切路径，验证真实、有效和保存 UID，任一失败均不得进入用户代码。
    unsafe {
        if libc::setresuid(uid, uid, uid) != 0
            || libc::syscall(libc::SYS_capset, CAP_HEADER.as_ptr(), [0u32; 6].as_ptr()) != 0
            || !unprivileged(uid)
        {
            libc::_exit(3);
        }
    }
    // fd 5 只由 runsc 启动时传入。浏览器不读取工作区变量，PID1 在确认子进程已降权后才读取。
    let input = unsafe { fs::File::from_raw_fd(5) };
    if child == 0 {
        drop(input);
        drop(wait);
        if ready.write_all(&[1]).is_err() {
            std::process::exit(4);
        }
        drop(ready);
        let mut browser = Browser::default();
        crate::kernel::listen(SOCKET, |req| browser.handle(req));
        return;
    }
    drop(ready);
    if wait.read_exact(&mut [0]).is_err() {
        std::process::exit(4);
    }
    drop(wait);
    let Ok(vars) = serde_json::from_reader::<_, std::collections::BTreeMap<String, String>>(input)
    else {
        std::process::exit(4);
    };
    for (key, val) in vars {
        std::env::set_var(key, val);
    }
    if std::env::set_current_dir("/home/user").is_err() {
        std::process::exit(5);
    }
    crate::kernel::serve(None);
}

pub fn request(req: &Value) -> Value {
    if unsafe { libc::geteuid() } != BROWSER_UID {
        return json!({"error":403});
    }
    let stream = SocketAddr::from_abstract_name(SOCKET).and_then(|a| UnixStream::connect_addr(&a));
    match stream {
        Ok(stream) if trusted(&stream) => {
            crate::rpc(stream, req).unwrap_or_else(|_| json!({"error":502}))
        }
        _ => json!({"error":502}),
    }
}

#[derive(Default)]
struct Browser(Option<Page>);

struct Page {
    child: Child,
    profile: String,
    stream: BufReader<UnixStream>,
    serial: u64,
    session: String,
    target: String,
    version: String,
    deadline: Instant,
    width: u64,
    height: u64,
    dialog: Option<String>,
    dialog_message: String,
    recording: bool,
    expires: u64,
    events: VecDeque<Value>,
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.profile);
    }
}

impl Browser {
    pub fn handle(&mut self, req: &Value) -> Value {
        if self
            .0
            .as_mut()
            .is_some_and(|p| !matches!(p.child.try_wait(), Ok(None)))
        {
            self.0 = None;
        }
        let action = str_field(req, "action").unwrap_or("");
        if action == "stop" {
            self.0 = None;
        }
        if action == "clearProfile" {
            let Some(old) = &self.0 else {
                return json!({"error":409});
            };
            if req["pid"] != old.child.id() {
                return json!({"error":409});
            }
            // 清空所有站点存储、缓存和后台页需要销毁整个临时资料目录，不保留此前 CDP 会话。
            let size = json!({"width":old.width,"height":old.height});
            let profile = old.profile.clone();
            self.0 = None;
            if fs::exists(profile).unwrap_or(true) {
                return json!({"error":507});
            }
            match Page::launch(&size) {
                Ok(page) => self.0 = Some(page),
                Err(error) => return json!({"error":error}),
            }
        }
        if action == "start" {
            if self.0.is_some() {
                return json!({"error":409});
            }
            match Page::launch(req) {
                Ok(page) => self.0 = Some(page),
                Err(error) => return json!({"error":error}),
            }
        }
        let Some(page) = &mut self.0 else {
            return if matches!(action, "stop" | "status" | "screen") {
                json!({"running":false,"available":std::path::Path::new(CHROME).is_file()})
            } else {
                json!({"error":409})
            };
        };
        page.deadline = Instant::now() + Duration::from_secs(8);
        if millis() >= page.expires {
            page.erase();
        }
        match page.act(action, req) {
            Ok(mut result) => {
                result["running"] = json!(true);
                result["pid"] = json!(page.child.id());
                result["version"] = json!(page.version);
                result["width"] = json!(page.width);
                result["height"] = json!(page.height);
                result["dialog"] = json!(page.dialog);
                if page.dialog.is_some() && !matches!(action, "events" | "captureLayout") {
                    result["dialogMessage"] = json!(page.dialog_message);
                }
                result["recording"] = json!(page.recording);
                result["eventCount"] = json!(page.events.len());
                result
            }
            Err(error) => {
                // 管道已失联或读到半帧时不能重放操作，丢弃连接和临时资料。
                if matches!(error, 502 | 504 | 413) {
                    self.0 = None;
                }
                json!({"error":error})
            }
        }
    }
}

impl Page {
    fn launch(req: &Value) -> Result<Self> {
        let width = req["width"].as_u64().unwrap_or(1024);
        let height = req["height"].as_u64().unwrap_or(720);
        if !(320..=1440).contains(&width) || !(240..=960).contains(&height) {
            return Err(400);
        }
        let (parent, child) = UnixStream::pair().map_err(|_| 502)?;
        parent
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|_| 502)?;
        let fd = child.as_raw_fd();
        let profile = format!("/tmp/chromium-{}", millis());
        let mut cmd = Command::new(CHROME);
        // 沙箱内没有特权 helper。隔离由外层无网络、非特权 gVisor 提供。
        // 单进程模式让 Chrome 在 64 个任务的现有限额内运行，不放宽整机限制。
        cmd.env_clear()
            .env("HOME", &profile)
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin:/bin")
            .args([
                "--no-sandbox",
                "--single-process",
                "--no-zygote",
                "--disable-gpu",
                "--disable-software-rasterizer",
                "--disable-dev-shm-usage",
                "--disable-background-networking",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-breakpad",
                "--disk-cache-size=1048576",
                "--remote-debugging-pipe",
            ])
            .arg(format!("--user-data-dir={profile}"))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Chrome 的 pipe 协议在 fd 3 读、fd 4 写，以 NUL 分帧。复用双向 socket，
        // 避免把可执行任意调试指令的 CDP 端口暴露给预览、转发或其他调用者。
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(fd, 3) < 0
                    || libc::dup2(fd, 4) < 0
                    || libc::fcntl(3, libc::F_SETFD, 0) < 0
                    || libc::fcntl(4, libc::F_SETFD, 0) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&profile)
            .map_err(|_| 507)?;
        let process = cmd.spawn().map_err(|_| {
            let _ = fs::remove_dir(&profile);
            502
        })?;
        drop(child);
        let mut page = Self {
            child: process,
            profile,
            stream: BufReader::new(parent),
            serial: 0,
            session: String::new(),
            target: String::new(),
            version: String::new(),
            deadline: Instant::now() + Duration::from_secs(10),
            width,
            height,
            dialog: None,
            dialog_message: String::new(),
            recording: false,
            expires: 0,
            events: VecDeque::new(),
        };
        let info = page.call("Browser.getVersion", json!({}))?;
        page.version = str_field(&info, "product").ok_or(502)?.to_owned();
        page.call(
            "Browser.setDownloadBehavior",
            json!({"behavior":"allow","downloadPath":DOWNLOADS}),
        )?;
        page.new_page()?;
        Ok(page)
    }

    fn new_page(&mut self) -> Result<()> {
        // 同一临时资料目录换一个新标签页，复用 Cookie 和 localStorage，不复制原标签的 sessionStorage。
        let target = self.call("Target.createTarget", json!({"url":"about:blank"}))?;
        let attached = self.call(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
        )?;
        if !self.target.is_empty() {
            self.call("Target.closeTarget", json!({"targetId":self.target}))?;
        }
        self.target = str_field(&target, "targetId").ok_or(502)?.to_owned();
        self.session = str_field(&attached, "sessionId").ok_or(502)?.to_owned();
        self.call("Page.enable", json!({}))?;
        self.call("Page.setLifecycleEventsEnabled", json!({"enabled":true}))?;
        self.resize(self.width, self.height)
    }

    fn resize(&mut self, width: u64, height: u64) -> Result<()> {
        if !(320..=1440).contains(&width) || !(240..=960).contains(&height) {
            return Err(400);
        }
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width":width,"height":height,"deviceScaleFactor":1,"mobile":false}),
        )?;
        self.width = width;
        self.height = height;
        Ok(())
    }

    fn capture_layout(&mut self) -> Result<Value> {
        // 不读取真实页像素。独立 JS 上下文只生成布局示意图，页面脚本不能替换 Canvas 和 DOM 方法。
        let tree = self.call("Page.getFrameTree", json!({}))?;
        let frame = &tree["frameTree"]["frame"]["id"];
        if !frame.is_string()
            || tree["frameTree"]["childFrames"]
                .as_array()
                .is_some_and(|frames| !frames.is_empty())
        {
            return Ok(Value::Null);
        }
        let world = self.call(
            "Page.createIsolatedWorld",
            json!({"frameId":frame,"worldName":"opensandbox-layout"}),
        )?;
        let context = world["executionContextId"].as_u64().ok_or(409)?;
        let mut result = self.call(
            "Runtime.evaluate",
            json!({
                "contextId":context, "expression":include_str!("layout.js"),"silent":true,
                "returnByValue":true,"timeout":700
            }),
        )?;
        if self.dialog.is_some() || result["exceptionDetails"].is_object() {
            return Ok(Value::Null);
        }
        Ok(result["result"]["value"].take())
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.serial += 1;
        let mut msg = json!({"id":self.serial,"method":method,"params":params});
        if !self.session.is_empty() && !method.starts_with("Target.") {
            msg["sessionId"] = json!(self.session);
        }
        let mut raw = msg.to_string().into_bytes();
        raw.push(0);
        self.stream.get_mut().write_all(&raw).map_err(|_| 502)?;
        let mut navigation = Value::Null;
        let mut loaded = Value::Null;
        loop {
            let left = self
                .deadline
                .checked_duration_since(Instant::now())
                .ok_or(504)?;
            self.stream
                .get_ref()
                .set_read_timeout(Some(left))
                .map_err(|_| 502)?;
            raw.clear();
            (&mut self.stream)
                .take(FRAME_LIMIT as u64 + 1)
                .read_until(0, &mut raw)
                .map_err(|err| {
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) {
                        504
                    } else {
                        502
                    }
                })?;
            if raw.len() > FRAME_LIMIT {
                return Err(413);
            }
            if raw.pop() != Some(0) {
                return Err(502);
            }
            let mut v: Value = serde_json::from_slice(&raw).map_err(|_| 502)?;
            // 模态弹窗会阻塞点击的应答。先交还控制权，下一次明确确认或取消，再跳过旧应答。
            if v["method"] == "Page.javascriptDialogOpening" {
                self.dialog = str_field(&v["params"], "type").map(String::from);
                self.dialog_message = crate::util::truncate_chars(
                    str_field(&v["params"], "message").unwrap_or(""),
                    320,
                );
                return Ok(json!({}));
            }
            // navigate 返回只表示已接收请求。等对应文档的 DOM 可用再向调用方确认。
            if v["method"] == "Page.lifecycleEvent" && v["params"]["name"] == "DOMContentLoaded" {
                loaded = v["params"]["loaderId"].take();
            }
            if v["id"] == self.serial {
                if v.get("error").is_some() {
                    return Err(400);
                }
                if method != "Page.navigate"
                    || v["result"].get("errorText").is_some()
                    || v["result"]["isDownload"] == true
                    || !v["result"]["loaderId"].is_string()
                {
                    return Ok(v["result"].take());
                }
                navigation = v["result"]["loaderId"].take();
            }
            if navigation.is_string() && navigation == loaded {
                return Ok(json!({}));
            }
        }
    }

    fn erase(&mut self) {
        self.events.clear();
        self.recording = false;
        self.expires = 0;
    }

    fn act(&mut self, action: &str, req: &Value) -> Result<Value> {
        if self.dialog.is_some()
            && !matches!(
                action,
                "dialog" | "screen" | "status" | "events" | "erase" | "record"
            )
        {
            return Err(409);
        }
        match action {
            "start" | "clearProfile" => {}
            "status" => return Ok(json!({})),
            "newPage" => self.new_page()?,
            "viewport" => self.resize(
                req["width"].as_u64().ok_or(400)?,
                req["height"].as_u64().ok_or(400)?,
            )?,
            "captureLayout" => return Ok(json!({"frame":self.capture_layout()?})),
            "screen" if self.dialog.is_some() => return Ok(json!({})),
            "screen" => {
                let mut frame = self.call("Page.captureScreenshot", json!({"format":"png"}))?;
                if str_field(&frame, "data").is_some_and(|v| v.len() > 2_000_000) {
                    frame = self.call(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","quality":75}),
                    )?;
                    frame["format"] = json!("jpeg");
                } else {
                    frame["format"] = json!("png");
                }
                return Ok(frame);
            }
            "events" => return Ok(json!({"events":self.events,"expiresAt":self.expires})),
            "erase" => self.erase(),
            "record" => {
                let enabled = req["enabled"].as_bool().ok_or(400)?;
                if enabled && !self.recording {
                    self.erase();
                    self.expires = millis() + 900_000;
                }
                self.recording = enabled;
            }
            "navigate" => {
                let result = self.call("Page.navigate", json!({"url":req["url"]}))?;
                if result.get("errorText").is_some() {
                    return Err(404);
                }
            }
            "fill" | "click" if req.get("selector").is_some() => {
                // 选择器始终作为字符串字面量传递，不接受用户拼接脚本。
                let selector = str_field(req, "selector").ok_or(400)?;
                let op = if action == "fill" {
                    "e.focus();e.select();"
                } else {
                    "e.click();"
                };
                let expr = format!("(()=>{{const e=document.querySelector({});if(!e||e.disabled)return false;{}return true}})()", json!(selector), op);
                let v = self.call(
                    "Runtime.evaluate",
                    json!({"expression":expr,"userGesture":true,"returnByValue":true}),
                )?;
                if self.dialog.is_none() && v["result"]["value"] != true {
                    return Err(404);
                }
                if action == "fill" && self.dialog.is_none() {
                    self.call("Input.insertText", json!({"text":req["text"]}))?;
                }
            }
            "click" => {
                for kind in ["mousePressed", "mouseReleased"] {
                    self.call("Input.dispatchMouseEvent",json!({"type":kind,"x":req["x"],"y":req["y"],"button":"left","clickCount":1}))?;
                    if self.dialog.is_some() {
                        break;
                    }
                }
            }
            "type" => {
                self.call("Input.insertText", json!({"text":req["text"]}))?;
            }
            "key" => {
                for kind in ["keyDown", "keyUp"] {
                    self.call("Input.dispatchKeyEvent",json!({"type":kind,"key":req["key"],"code":req["key"],"windowsVirtualKeyCode":req["keyCode"]}))?;
                    if self.dialog.is_some() {
                        break;
                    }
                }
            }
            "scroll" => {
                self.call("Input.dispatchMouseEvent",json!({"type":"mouseWheel","x":req["x"],"y":req["y"],"deltaX":0,"deltaY":req["delta"]}))?;
            }
            "dialog" => {
                self.call(
                    "Page.handleJavaScriptDialog",
                    json!({"accept":req["accept"]}),
                )?;
                self.dialog = None;
                self.dialog_message.clear();
            }
            _ => return Err(400),
        }
        // 回放只保留至多 128 个动作的时间线，绝不写入截图、地址、输入、选择器、弹窗或按键内容。
        if self.recording && action != "record" {
            if self.events.len() == 128 {
                self.events.pop_front();
            }
            self.events
                .push_back(json!({"time":millis(),"action":action}));
        }
        Ok(json!({}))
    }
}
