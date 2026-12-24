//! 可信管理进程通过 kubectl exec 的标准流接收操作。客体请求仅转交 gVisor 内的 opensandbox-guest。
use super::*;
use std::io::{BufRead, Read, Write};

fn operation(e: &Engine, sid: &str, req: &V) -> Result<V> {
    let session = || -> Result<Session> {
        let s: Session = serde_json::from_value(req["session"].clone())?;
        // 桌面只允许使用本基镜像签出的独立根，普通实例不能借模板字段切入桌面。
        let image_ok = if s.cfg.desktop {
            crate::desktop::template().is_some_and(|v| v["_image"] == s.cfg.image)
        } else {
            s.cfg.image == e.image
        };
        if s.id != sid || !image_ok {
            return Err(Fault::worker("执行镜像与会话不匹配"));
        }
        Ok(s)
    };
    let state = e.bundle(sid).join("captured");
    match req["op"].as_str().unwrap_or("") {
        "start" => e.start(&session()?)?,
        "restore_prepare" => {
            disk::mount(&e.work(sid), session()?.cfg.shape.disk)?;
            fs::create_dir(&state)?;
        }
        "restore" => {
            let s = session()?;
            if req["memory"] == true {
                e.restore_state(&s, &state)?;
            } else {
                e.start(&s)?;
            }
            disk::remove(&state)?;
        }
        "checkpoint" | "checkpoint_status" => {
            // 新通道可能早于旧通道退出。只在一次操作期间持有目录锁，进程退出即释放。
            let guard = fs::File::open(e.bundle(sid))?;
            guard.try_lock().map_err(|_| Fault::busy())?;
            if state.try_exists()? && !state.is_dir() {
                return Err(capture_interrupted());
            }
            if req["op"] == "checkpoint_status" {
                // 捕获完成以 runsc 成功后的原子改名为准，查询不重新执行捕获。
                if state.is_dir() {
                    return Ok(json!(true));
                }
                if e.is_paused(sid).is_ok() {
                    return Ok(json!(false));
                }
                return Err(capture_interrupted());
            }
            if !state.is_dir() {
                // 仅新发起的暂停可以清理上次失败的半成品，原进程不在时保留证据。
                let pending = e.bundle(sid).join("pending");
                if pending.is_dir() {
                    e.is_paused(sid)?;
                    disk::remove(&pending)?;
                }
                e.capture_state(sid)?;
            }
        }
        "rpc" => return e.rpc(sid, &req["body"]),
        "volume" => return volumes::pod(e, sid, req),
        "paused" => return Ok(json!(e.is_paused(sid)?)),
        "freeze" => e.freeze(sid)?,
        "resume" => e.unfreeze(sid)?,
        "usage" => return Ok(json!(disk::usage(sid, &e.work(sid))?)),
        "disk" => {
            let mb = req["size"]
                .as_i64()
                .filter(|n| *n > 0)
                .ok_or_else(|| Fault::bad("工作盘容量无效"))?;
            if !e.is_paused(sid)? {
                return Err(Fault::conflict("变配前需要挂起客体"));
            }
            disk::remount(&e.work(sid), mb)?;
        }
        _ => return Err(Fault::denied()),
    }
    Ok(V::Null)
}

// 只转发双向流。身份与端口策略已在网关校验，客体侧仍固定为无特权 UID。
async fn bridge(e: &Engine, sid: &str, port: u16) -> anyhow::Result<()> {
    use tokio::io::{self, AsyncWriteExt};
    let mut guest = e.port_stream(sid, port).await?;
    let mut tx = guest.stdin.take().unwrap();
    let mut rx = guest.stdout.take().unwrap();
    let mut stdout = io::stdout();
    stdout.write_all(&[1]).await?;
    stdout.flush().await?;
    let mut stdin = io::stdin();
    let input = async move {
        io::copy(&mut stdin, &mut tx).await?;
        tx.shutdown().await
    };
    let sending = tokio::spawn(input);
    let reply = io::copy(&mut rx, &mut stdout).await;
    sending.abort();
    reply?;
    stdout.flush().await?;
    Ok(())
}

pub(super) async fn run() -> anyhow::Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let e = Engine::new()?;
    let sid = std::env::var("OPENSANDBOX_POD_SESSION")?;
    anyhow::ensure!(safe_id(&sid) && sid.starts_with("rl-"), "invalid session");
    match args.first().map(String::as_str) {
        Some("pod-channel") => {
            let mut source = std::io::stdin().lock();
            let mut out = std::io::stdout().lock();
            let mut buf = Vec::new();
            loop {
                buf.clear();
                if source
                    .by_ref()
                    .take(channel::REQUEST_LIMIT + 1)
                    .read_until(b'\n', &mut buf)?
                    == 0
                {
                    break;
                }
                anyhow::ensure!(buf.last() == Some(&b'\n'), "invalid frame");
                let result = operation(&e, &sid, &serde_json::from_slice(&buf)?);
                serde_json::to_writer(&mut out, &result)?;
                out.write_all(b"\n")?;
                out.flush()?;
            }
        }
        Some("pod-artifact") if args.len() == 2 && args[1] == sid => artifact::receive()?,
        Some("pod-volume") if args.get(2) == Some(&sid) => volumes::stream(&e, &args[1..])?,
        Some("pod-port") if args.len() == 2 => bridge(&e, &sid, args[1].parse()?).await?,
        _ => anyhow::bail!("unknown pod operation"),
    }
    Ok(())
}
