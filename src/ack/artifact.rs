//! 制品经独立二进制流交付，避免把层内容放入 Pod 清单、命令行或管理通道的 JSON。
use crate::{model::*, oci::Artifact, store::run_root};
use std::{
    io::{self, BufRead, Read, Write},
    process::Stdio,
};

pub(super) fn prepare(s: &Session) -> Result<()> {
    let Some(artifact) = &s.cfg.artifact else {
        return Ok(());
    };
    // 只读批准制品的摘要目录。先复核控制器的缓存，损坏时不向执行 Pod 发送任何字节。
    artifact.mounts()?;
    let mut child = super::transfer(&s.id, true)
        .args(["/opensandbox/opensandbox", "pod-artifact", &s.id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let sent = send(artifact, child.stdin.take().unwrap());
    if sent.is_err() {
        let _ = child.kill();
    }
    let response = child.wait_with_output()?;
    // kubectl 的原始错误可能包含集群地址，业务侧只接收固定错误。未收到清单回执不能启动客体。
    if sent.is_err()
        || !response.status.success()
        || response.stdout != artifact.digest().as_bytes()
    {
        return Err(Fault::worker(
            "执行 Pod 未确认只读应用层，请检查节点制品和传输状态",
        ));
    }
    Ok(())
}

fn send(artifact: &Artifact, mut out: impl Write) -> anyhow::Result<()> {
    // 只发已授权的制品描述和普通文件，不传会话配置、节点路径、环境变量或凭据。
    serde_json::to_writer(&mut out, artifact)?;
    out.write_all(b"\n")?;
    artifact.send_layers(out)
}

pub(super) fn receive() -> anyhow::Result<()> {
    anyhow::ensure!(super::inside(), "仅允许在独立执行 Pod 内交付制品");
    let mut input = io::stdin().lock();
    let mut header = Vec::new();
    input.by_ref().take(4096).read_until(b'\n', &mut header)?;
    anyhow::ensure!(header.last() == Some(&b'\n'), "制品描述过大或不完整");
    let artifact: Artifact = serde_json::from_slice(&header)?;
    artifact.receive_layers(input, &run_root())?;
    // 后续启动与恢复仍按独立管理通道传来的会话配置重新核对文件树并只读挂载。
    io::stdout()
        .lock()
        .write_all(artifact.digest().as_bytes())?;
    Ok(())
}
