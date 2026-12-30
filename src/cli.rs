//! 本机进程管理。校验 PID、启动时刻、路径和可执行文件，避免向已复用 PID 发信号。
use crate::{model::safe_id, store::*};
use anyhow::{bail, ensure};
use serde_json::{Value as V, json};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    process::{Command, Stdio},
    time::Duration,
};

fn tick(pid: u32) -> Option<String> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    raw.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)
        .map(str::to_owned)
}
fn pid_path(role: &str) -> std::path::PathBuf {
    let suffix = if role == "worker" {
        node_id()
    } else {
        api_port().to_string()
    };
    run_root().join(format!("{role}-{suffix}.pid"))
}
pub(crate) fn running(role: &str) -> Option<u32> {
    running_at(role, &pid_path(role))
}
fn running_at(role: &str, path: &std::path::Path) -> Option<u32> {
    let raw = fs::read_to_string(path).ok()?;
    let (pid, started) = raw.trim().split_once(' ')?;
    let pid: u32 = pid.parse().ok()?;
    if tick(pid)? != started {
        return None;
    }
    let folder = std::path::PathBuf::from(format!("/proc/{pid}"));
    let args = fs::read(folder.join("cmdline")).ok()?;
    let app = fs::read_link(folder.join("exe")).ok()?;
    let exe = std::env::current_exe().ok()?;
    if fs::read_link(folder.join("cwd")).ok()? != home()
        || app
            .as_os_str()
            .to_string_lossy()
            .trim_end_matches(" (deleted)")
            != exe.to_string_lossy()
        || args.split(|b| *b == 0).nth(1)? != role.as_bytes()
    {
        return None;
    }
    Some(pid)
}
fn record_pid(role: &str, pid: u32) -> anyhow::Result<()> {
    let started = tick(pid).ok_or_else(|| anyhow::anyhow!("进程已退出"))?;
    fs::write(pid_path(role), format!("{pid} {started}\n"))?;
    Ok(())
}

fn managed() -> bool {
    run_root().join("systemd").exists()
}

// systemd 直接托管前台进程。沿用手动模式的 PID 与启动时刻，链接签发仍须核对 API 实例标记。
pub async fn foreground(role: &str) -> anyhow::Result<()> {
    ensure!(safe_id(&scope()) && safe_id(&node_id()), "非法工作目录名");
    // 无状态副本的进程由容器编排器管理，无需访问本机 PID 和托管标记。
    if stateless_api() {
        return crate::gateway::serve().await;
    }
    let unit = std::env::args().nth(2).as_deref() == Some("--systemd");
    ensure!(
        unit == managed(),
        "托管方式不匹配，请检查 ./opensandbox systemd status"
    );
    if unit {
        ensure!(
            std::env::var_os("INVOCATION_ID").is_some(),
            "请由 systemd 启动"
        );
        ensure!(running(role).is_none(), "{role} 已经运行");
        record_pid(role, std::process::id())?;
    }
    if role == "serve" && std::env::var_os("OPENSANDBOX_COMPOSE").is_some() {
        fs::create_dir_all(run_root())?;
        record_pid(role, std::process::id())?;
    }
    let result = match role {
        "serve" => crate::gateway::serve().await,
        "worker" => {
            // 注册执行节点前验证独立密钥环，遗失密钥的节点不能继续承接新任务。
            crate::checkpoint::prepare_worker()?;
            crate::worker::serve().await
        }
        "exporter" => crate::exporter::serve().await,
        _ => unreachable!(),
    };
    if unit && running(role) == Some(std::process::id()) {
        let _ = fs::remove_file(pid_path(role));
    }
    result
}

// 安装脚本持有同一把 manage.lock。切换方式前也要检查旧端口、其他副本留下的有效 PID。
fn preflight() -> anyhow::Result<()> {
    for entry in fs::read_dir(run_root())? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((role, _)) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".pid"))
            .and_then(|s| s.split_once('-'))
        else {
            continue;
        };
        if matches!(role, "serve" | "worker" | "exporter")
            && running_at(role, &entry.path()).is_some()
        {
            bail!("{role} 正在手动运行，请先用 ./opensandbox down 停止服务");
        }
    }
    let mut listeners = Vec::new();
    for port in [
        api_port(),
        worker_port(),
        port("OPENSANDBOX_EXPORTER_PORT", 19101),
        port("OPENSANDBOX_TLS_PORT", 18443),
    ] {
        if port != 0 {
            listeners.push(
                std::net::TcpListener::bind(("127.0.0.1", port))
                    .map_err(|e| anyhow::anyhow!("端口 {port} 不可用：{e}"))?,
            );
        }
    }
    Ok(())
}

async fn start(role: &str, port: u16) -> anyhow::Result<()> {
    let tls = if role == "worker" {
        crate::worker::mtls::client()?
    } else {
        None
    };
    let address = if tls.is_some() {
        url(port).replacen("http://", "https://", 1)
    } else {
        url(port)
    };
    let client = tls.unwrap_or_else(http);
    if running(role).is_some() {
        let reply = client
            .get(format!("{address}/readyz"))
            .send()
            .await?
            .error_for_status()?;
        if role == "worker" {
            // 同机不同端口都可能就绪，重复启动不能把另一个节点当作本节点，或暗中改变原有归属。
            let info = reply.json::<V>().await?;
            ensure!(
                info["namespace"] == scope()
                    && info["node"] == node_id()
                    && std::env::var("OPENSANDBOX_POOL_ID")
                        .ok()
                        .is_none_or(|id| info["pool"] == id),
                "已运行节点的端口或资源池不匹配，请核对原注册信息"
            );
        }
        println!("{role} 已就绪 {address}");
        return Ok(());
    }
    let bind = std::net::TcpListener::bind(("127.0.0.1", port))?;
    let path = run_root().join(format!("{role}-{port}.log"));
    if path.metadata().is_ok_and(|m| m.len() >= 4 * 1024 * 1024) {
        fs::rename(&path, path.with_extension("previous"))?
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)?;
    drop(bind);
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg(role)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // 后台进程独立于 SSH 的会话与终端。
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();
    record_pid(role, pid)?;
    // 首次运行可能需要解包并签名内置镜像，或从空盘取回完整内容包。
    let attempts = if role == "worker" { 5000 } else { 450 };
    for _ in 0..attempts {
        if child.try_wait()?.is_some() {
            break;
        }
        if client
            .get(format!("{address}/readyz"))
            .timeout(Duration::from_secs(1))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
        {
            println!("{role} 就绪 {address}");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    if child.try_wait()?.is_none() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    bail!("{role} 启动失败，详见 {}", path.display())
}
async fn stop(role: &str) -> anyhow::Result<()> {
    let Some(pid) = running(role) else {
        return Ok(());
    };
    if unsafe { libc::kill(pid as i32, libc::SIGTERM) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    for _ in 0..1200 {
        if running(role).is_none() {
            fs::remove_file(pid_path(role))?;
            println!("{role} 已停止");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    bail!("{role} 正在处理退出请求，请检查日志")
}
async fn link(role: &str) -> anyhow::Result<()> {
    ensure!(
        running("serve").is_some(),
        "当前端口未由此目录的 API 进程接管"
    );
    let base = url(api_port());
    let client = http();
    let info = client
        .get(format!("{base}/controlz"))
        .send()
        .await?
        .error_for_status()?
        .json::<V>()
        .await?;
    let mark = fs::read_to_string(run_root().join(format!("api-{}.instance", api_port())))?;
    ensure!(info["instance"] == mark, "端口身份不匹配，未发送凭据");
    let admin = !matches!(role, "demo" | "other");
    let req = if admin {
        let mut identity = json!({"role":role});
        if let Ok(operator) = std::env::var("OPENSANDBOX_OPERATOR") {
            identity["operator"] = json!(operator);
        }
        client
            .post(format!("{base}/admin/tickets"))
            .header("x-admin-key", secret("admin.key")?)
            .json(&identity)
    } else {
        client
            .post(format!("{base}/ops/tickets"))
            .header("x-api-key", secret(&format!("{role}.key"))?)
    };
    let res = req.send().await?.error_for_status()?.json::<V>().await?;
    let ticket = res["ticket"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("未获得短期凭证"))?;
    let entry = if admin { "admin" } else { "sandbox/instances" };
    println!("{base}/{entry}#login={ticket}");
    Ok(())
}
pub async fn manage(command: &str) -> anyhow::Result<()> {
    if command == "template-builder" {
        return crate::builds::online::worker().await;
    }
    if command == "template-import" {
        let args = std::env::args().skip(2).collect::<Vec<_>>();
        return tokio::task::spawn_blocking(move || crate::oci::template_import(&args)).await?;
    }
    ensure!(safe_id(&scope()) && safe_id(&node_id()), "非法工作目录名");
    fs::create_dir_all(run_root())?;
    if command == "systemd-check" {
        return preflight();
    }
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(run_root().join("manage.lock"))?;
    lock.lock()?;
    if managed()
        && (command.ends_with("-up")
            || command.ends_with("-down")
            || matches!(command, "up" | "down" | "restart"))
    {
        bail!("此部署由 systemd 托管，请使用 ./opensandbox systemd start|stop|restart");
    }
    match command {
        "up" | "restart" => {
            if command == "restart" {
                stop("serve").await?;
                stop("exporter").await?;
                stop("worker").await?;
            }
            start("worker", worker_port()).await?;
            start("serve", api_port()).await?;
            start("exporter", port("OPENSANDBOX_EXPORTER_PORT", 19101)).await?;
        }
        "worker-up" => start("worker", worker_port()).await?,
        "api-up" => start("serve", api_port()).await?,
        "exporter-up" => start("exporter", port("OPENSANDBOX_EXPORTER_PORT", 19101)).await?,
        "worker-down" => stop("worker").await?,
        "api-down" => stop("serve").await?,
        "exporter-down" => stop("exporter").await?,
        "down" => {
            stop("serve").await?;
            stop("exporter").await?;
            stop("worker").await?;
        }
        "link" => link("demo").await?,
        "admin" | "ops" | "viewer" | "reviewer" | "other" => link(command).await?,
        "status" => {
            for role in ["worker", "serve", "exporter"] {
                println!(
                    "{role} {}",
                    running(role)
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "未运行".into())
                );
            }
            println!(
                "{}",
                http()
                    .get(format!("{}/readyz", url(api_port())))
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<V>()
                    .await?
            );
        }
        _ => bail!("未知命令"),
    }
    Ok(())
}
