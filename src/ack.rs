//! Kubernetes 上每代会话独享一个 Pod。控制器持有集群凭据，客体只能与本 Pod 内的 gVisor 通信。
mod artifact;
mod channel;
mod guest;
mod pods;
mod resize;
pub(crate) mod volumes;
pub(crate) mod vpa;

use crate::{checkpoint::Checkpoint, disk, engine::Engine, model::*};
use serde_json::{Value as V, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

pub fn enabled() -> bool {
    std::env::var("OPENSANDBOX_EXECUTOR").as_deref() == Ok("kubernetes")
}

pub fn inside() -> bool {
    std::env::var("OPENSANDBOX_SANDBOX_POD").as_deref() == Ok("1")
}

fn kube() -> Command {
    kube_timeout(12)
}

fn kube_timeout(seconds: u64) -> Command {
    let mut cmd = Command::new("/usr/bin/timeout");
    // 同时约束 kubectl 与凭证插件的等待时间，管理连接不走用户 shell。
    cmd.args([
        "-k",
        "3s",
        &format!("{}s", seconds + 4),
        &std::env::var("OPENSANDBOX_KUBECTL").unwrap_or_else(|_| "kubectl".to_string()),
        "--namespace",
        &std::env::var("OPENSANDBOX_K8S_NAMESPACE").unwrap_or_else(|_| "opensandbox-sandboxes".to_string()),
        &format!("--request-timeout={seconds}s"),
    ]);
    cmd
}

fn pod_name(sid: &str) -> String {
    format!("opensandbox-{sid}")
}

pub(crate) fn exec(sid: &str) -> Command {
    transfer(sid, true)
}

pub(crate) fn transfer(sid: &str, input: bool) -> Command {
    let mut cmd = kube_timeout(120);
    // 只下载时不要打开 stdin。空输入的半关闭在部分 API Server 上会提前中止大文件响应。
    cmd.arg("exec");
    if input {
        cmd.arg("-i");
    }
    cmd.args([&pod_name(sid), "-c", "runtime", "--"]);
    cmd
}

fn offline() -> Fault {
    Fault::new(
        503,
        "kubernetes",
        "执行集群未确认操作结果，请检查集群连接和沙箱事件",
    )
}

fn capture_interrupted() -> Fault {
    Fault::new(503, "capture_interrupted", "未确认原进程或完整检查点")
}

fn exchange(cmd: &mut Command, body: &V) -> Result<V> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // 数据和环境变量只走标准输入，不能随进程参数、Pod 清单或错误日志外泄。
    let sent = child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(body)?);
    let out = child.wait_with_output()?;
    if !out.status.success() || sent.is_err() {
        let err = String::from_utf8_lossy(&out.stderr);
        let reason = [
            "Forbidden",
            "Unauthorized",
            "not found",
            "unable to upgrade",
            "timed out",
            "invalid",
            "Conflict",
            "connection reset",
            "container not found",
            "exited with",
        ]
        .iter()
        .find(|m| err.contains(**m));
        tracing::warn!(code=?out.status.code(),?reason,"cluster operation failed");
        return Err(offline());
    }
    serde_json::from_slice(&out.stdout).map_err(|_| offline())
}

use channel::call;
pub(crate) use pods::gone;

pub async fn pod_main() -> anyhow::Result<()> {
    guest::run().await
}

pub fn port(sid: &str, port: u16) -> Command {
    let mut cmd = exec(sid);
    cmd.args(["/opensandbox/opensandbox", "pod-port", &port.to_string()]);
    cmd
}

pub fn live(e: &Engine) -> Result<Vec<String>> {
    pods::inventory(e)
}

pub fn populated(sid: &str) -> bool {
    crate::store::run_root()
        .join("worker")
        .join(crate::store::node_id())
        .join(sid)
        .join("active")
        .is_file()
}

pub fn rpc(sid: &str, body: &V) -> Result<V> {
    call(sid, &json!({"op":"rpc","body":body}))
}

pub fn paused(sid: &str) -> Result<bool> {
    call(sid, &json!({"op":"paused"}))?
        .as_bool()
        .ok_or_else(offline)
}

pub fn freeze(sid: &str, freeze: bool) -> Result<()> {
    call(sid, &json!({"op":if freeze{"freeze"}else{"resume"}}))?;
    Ok(())
}

pub fn usage(sid: &str) -> Result<Stats> {
    Ok(serde_json::from_value(call(sid, &json!({"op":"usage"}))?)?)
}

pub fn bind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    volumes::bind(e, sid, m)
}
pub fn unbind(e: &Engine, sid: &str, m: &Mount) -> Result<()> {
    volumes::unbind(e, sid, m)
}

pub fn launch(e: &Engine, s: &Session, source: Option<(&Path, &str, u64, bool)>) -> Result<()> {
    let sid = &s.id;
    let dir = e.bundle(sid);
    fs::create_dir_all(&dir)?;
    volumes::ensure_idle(e, sid)?;
    pods::create(e, s)?;
    let result = (|| {
        // 先核对只读制品树，再接入该会话的可写卷。恢复也必须使用创建时的制品版本。
        artifact::prepare(s)?;
        volumes::prepare(e, s)?;
        if let Some((path, origin, generation, memory)) = source {
            call(sid, &json!({"op":"restore_prepare","session":s}))?;
            let ck = Checkpoint {
                origin,
                generation,
                image: &s.cfg.image,
            };
            ck.load_pod(sid, path, memory)?;
            call(sid, &json!({"op":"restore","session":s,"memory":memory}))?;
        } else {
            call(sid, &json!({"op":"start","session":s}))?;
        }
        // Pod Ready 只表示执行环境已装好；确认 gVisor 客体与模板探针后才计作可用。
        let state = usage(sid)?;
        if state.shape != s.cfg.shape {
            return Err(Fault::worker("执行 Pod 实际配额不匹配"));
        }
        fs::copy(dir.join("pod.uid"), dir.join("active"))?;
        Ok(())
    })();
    if result.is_err() {
        // 新建/恢复在交付前失败，不把部分解包的临时文件回写到持久卷。
        volumes::discard(e, sid)?;
    }
    result
}

pub fn stop(e: &Engine, sid: &str) -> Result<()> {
    let dir = e.bundle(sid);
    if dir.join("ack-volumes").is_file() {
        if gone(e, sid)? {
            // 被外部删除的 Pod 已无法回传。回收时只解除占用，绝不覆盖最后的已确认卷副本。
            volumes::discard(e, sid)?;
        } else {
            if populated(sid) {
                freeze(sid, true)?;
            }
            volumes::flush(e, sid)?;
        }
    }
    pods::remove(e, sid)
}

pub fn checkpoint(e: &Engine, s: &Session) -> Result<u64> {
    let dir = e.bundle(&s.id);
    disk::remove(&dir.join("pending"))?;
    disk::remove(&e.snapshot(&s.id))?;
    if s.disk_paused {
        let bytes = copy_disk(s, &dir.join("pending"))?;
        fs::rename(dir.join("pending"), e.snapshot(&s.id))?;
        stop(e, &s.id)?;
        return Ok(bytes);
    }
    // 先记录捕获意图。若传输时控制器退出，可用同一 Pod 已停写的状态继续密封。
    fs::create_dir_all(dir.join("captured"))?;
    call(&s.id, &json!({"op":"checkpoint"}))?;
    seal(e, s)
}

pub fn publish(e: &Engine, s: &Session) -> Result<u64> {
    let sid = &s.id;
    // 仅用于接管未完成的发布。通道中断后只能查询，不能再次发起有副作用的捕获。
    let captured = match call(sid, &json!({"op":"checkpoint_status"})) {
        Ok(value) => value.as_bool().ok_or_else(offline)?,
        Err(err) if err.reason == "forbidden" => {
            // 旧版管理进程不认识查询操作。仅探测旧版约定的目录，不向客体重发原请求。
            let path = format!("/opensandbox/.state/runs/opensandbox/worker/node-local/{sid}/captured");
            let out = transfer(sid, false)
                .args([
                    "/bin/sh",
                    "-ec",
                    r#"if test -d "$1"; then echo yes; else echo no; fi"#,
                    "opensandbox",
                    &path,
                ])
                .output()?;
            if !out.status.success() {
                return Err(offline());
            }
            match out.stdout.as_slice() {
                b"yes\n" => true,
                b"no\n" => {
                    match paused(sid) {
                        Ok(_) => (),
                        Err(err) if err.reason == "runtime" => return Err(capture_interrupted()),
                        Err(err) => return Err(err),
                    }
                    false
                }
                _ => return Err(offline()),
            }
        }
        Err(err) => return Err(err),
    };
    if !captured {
        return Err(Fault::new(503, "capture_live", "捕获未完成，原进程仍在"));
    }
    seal(e, s)
}

fn seal(e: &Engine, s: &Session) -> Result<u64> {
    let sid = &s.id;
    let dir = e.bundle(sid);
    if dir.join("active").try_exists()? {
        fs::remove_file(dir.join("active"))?;
    }
    let temp = dir.join("pending");
    disk::remove(&temp)?;
    let bytes = Checkpoint::of(s).save_pod(sid, &temp, true)?;
    fs::rename(temp, e.snapshot(sid))?;
    volumes::flush(e, sid)?;
    pods::remove(e, sid)?;
    disk::remove(&dir.join("captured"))?;
    Ok(bytes)
}

pub fn copy_disk(s: &Session, dest: &Path) -> Result<u64> {
    freeze(&s.id, true)?;
    let result = Checkpoint::of(s).save_pod(&s.id, dest, false);
    if !s.disk_paused {
        freeze(&s.id, false)?;
    }
    result
}

fn resize_disk(sid: &str, mb: i64) -> Result<()> {
    call(sid, &json!({"op":"disk","size":mb}))?;
    Ok(())
}

pub fn change(sid: &str, target: Shape) -> Result<Stats> {
    // 先停止客体的写入与内存增长，保持同一个 Pod 及进程。磁盘用工作目录的真实容量限制。
    freeze(sid, true)?;
    let result = (|| {
        let used = usage(sid)?;
        let before = used.shape;
        disk::fits(before, target, &used)?;
        if target.disk != before.disk {
            resize_disk(sid, target.disk)?;
        }
        if let Err(err) = resize::patch(sid, before, target) {
            if target.disk != before.disk {
                resize_disk(sid, before.disk)?;
            }
            return Err(err);
        }
        let actual = usage(sid)?;
        if actual.shape != target {
            return Err(Fault::new(
                503,
                "resize_unknown",
                "等待 cgroup 和工作盘实际限制一致后重试",
            ));
        }
        Ok(actual)
    })();
    // 在提交结果未知时继续保留冻结，控制器会依据库里的意图回读并完成回滚。
    if !result
        .as_ref()
        .is_err_and(|err| matches!(err.reason.as_str(), "resize_unknown" | "kubernetes"))
    {
        freeze(sid, false)?;
    }
    result
}
