//! X11 客户端全部在无网络的普通用户客体里执行，固定使用客体自己的显示器。
use crate::{
    files,
    util::{b64, str_field, u64_field, FILE},
};
use serde_json::{json, Value};
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(program: &str, args: &[&str]) -> Result<Vec<u8>, i32> {
    // X11 客户端可能遇到挂起的服务端。限制往返时间和读取量，不让其堵住 PID1。
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("DISPLAY", ":9")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| 502)?;
    // 直接回收子进程，避免每次截图都留下脱离父进程的 timeout 计时器。
    let stdout = child.stdout.take().unwrap();
    let read = thread::spawn(move || {
        let mut data = Vec::new();
        stdout
            .take(FILE as u64 + 1)
            .read_to_end(&mut data)
            .map(|_| data)
    });
    let until = Instant::now() + Duration::from_millis(1600);
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let status = child.wait().map_err(|_| 502)?;
    let data = read.join().map_err(|_| 502)?.map_err(|_| 502)?;
    if data.len() > FILE {
        return Err(413);
    }
    if !status.success() {
        return Err(502);
    }
    Ok(data)
}

fn xdo(args: &[&str]) -> Result<String, i32> {
    let out = run("/usr/bin/xdotool", args)?;
    Ok(String::from_utf8_lossy(&out).trim().into())
}

fn number(req: &Value, field: &str) -> Result<String, i32> {
    Ok(u64_field(req, field).ok_or(400)?.to_string())
}
fn windows() -> Vec<u32> {
    xdo(&["search", "--onlyvisible", "--class", "NEdit"])
        .unwrap_or_default()
        .lines()
        .filter_map(|s| s.parse::<u32>().ok())
        .take(64)
        .collect()
}

fn apply(req: &Value) -> Result<Value, i32> {
    match str_field(req, "action") {
        Some("screen") => {
            let png = run(
                "/usr/bin/scrot",
                &["-z", "-Z", "3", "--format", "png", "-F", "-"],
            )?;
            if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err(502);
            }
            let windows = windows();
            let title = xdo(&["getwindowfocus", "getwindowname"]).unwrap_or_default();
            return Ok(
                json!({"image":b64(&png),"width":960,"height":600,"windows":windows,"title":title.chars().take(256).collect::<String>()}),
            );
        }
        Some("open") => {
            let path = str_field(req, "path").ok_or(400)?;
            if !path.starts_with("/home/user/") {
                return Err(403);
            }
            // 和文件 API 一样拒绝目录、链接和设备。argv 中只有绝对路径，不将文件名拼成命令。
            let info = files::dispatch(&json!({"op":"FileInfo","path":path}));
            if info.get("error").is_some() {
                return Ok(info);
            }
            if info["size"].as_u64().unwrap_or_default() > FILE as u64 {
                return Err(413);
            }
            // 图形窗口由 PID1 持有，短命的 runsc exec 退出后仍然存在，空闲时可连同未保存的缓冲区暂停。
            let previous = windows();
            let mut result = crate::dispatch(&json!({"op":"spawn","service":true,
                "argv":["/usr/bin/nedit","-noautosave","-noautoindent","-geometry","96x29+48+28","--",path],
                "env":{"DISPLAY":":9","LANG":"C","HOME":"/tmp"}}));
            // 刚拿到 PID 时窗口通常未初始化。等待新窗口，避免第一批键入落在旧窗口上。
            let deadline = Instant::now() + Duration::from_secs(6);
            while result["pid"].is_number() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(80));
                if let Some(id) = windows().into_iter().find(|id| !previous.contains(id)) {
                    result["window"] = json!(id);
                    return Ok(result);
                }
            }
            // 进程已经启动并不代表可以安全输入，禁止把上一窗口当作本次打开的目标。
            if result["pid"].is_number() {
                return Err(504);
            }
            return Ok(result);
        }
        Some("click") => {
            xdo(&[
                "mousemove",
                &number(req, "x")?,
                &number(req, "y")?,
                "click",
                "1",
            ])?;
        }
        Some("focus") => {
            let id = number(req, "window")?;
            xdo(&["windowraise", &id, "windowfocus", &id])?;
        }
        Some("type") => {
            xdo(&[
                "type",
                "--delay",
                "3",
                "--",
                str_field(req, "text").ok_or(400)?,
            ])?;
        }
        Some("key") => {
            xdo(&["key", str_field(req, "key").ok_or(400)?])?;
        }
        _ => return Err(400),
    }
    Ok(json!({}))
}

pub fn dispatch(req: &Value) -> Value {
    apply(req).unwrap_or_else(|code| json!({"error":code}))
}
