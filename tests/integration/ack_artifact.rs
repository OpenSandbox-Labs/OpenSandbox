//! 真实控制器文件树送入独立的 pod-artifact 进程，完全不连接集群、数据库或凭据服务。
use super::*;
use std::process::{Command, Stdio};

fn transfer(state: &Path, expected: &str, target: &str, data: &[u8]) -> Result<Option<Vec<u8>>> {
    // 制品传输只依赖镜像索引，不执行沙箱。隔离测试目录，避免依赖开发机的预热缓存。
    fs::create_dir_all(state.join(".cache/images/base"))?;
    fs::write(state.join(".cache/image"), "base")?;
    let mut child = Command::new(std::env::current_dir()?.join("target/debug/opensandbox"))
        .current_dir(state)
        .env_clear()
        .env("OPENSANDBOX_SANDBOX_POD", "1")
        .env("OPENSANDBOX_POD_SESSION", expected)
        .env("OPENSANDBOX_STATE", state)
        .args(["pod-artifact", target])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(data);
    let reply = child.wait_with_output()?;
    if !reply.status.success() {
        ensure!(reply.stdout.is_empty(), "失败时不应确认发布");
        return Ok(None);
    }
    written?;
    Ok(Some(reply.stdout))
}

#[test]
fn ack_artifact_stream() -> Result<()> {
    ensure!(
        crate::store::scope().starts_with("opensandbox_test_"),
        "仅限隔离验收空间"
    );
    let work = tempfile::tempdir()?;
    let root = work.path().canonicalize()?;
    let source = root.join("source");
    let layout = root.join("layout");
    let sid = crate::model::id("rl");
    fs::create_dir_all(source.join("app/bin"))?;
    fs::create_dir(source.join("deps"))?;
    fs::write(source.join("deps/data"), sid.as_bytes())?;
    let file = source.join("app/bin/运行");
    let marker = crate::model::random(16);
    fs::write(
        &file,
        format!("{}{}", "X".repeat(MIB as usize + 33), marker),
    )?;
    fs::set_permissions(file, Permissions::from_mode(0o755))?;
    crate::oci::pack(&[source.display().to_string(), layout.display().to_string()])?;
    let index: V = serde_json::from_slice(&fs::read(layout.join("index.json"))?)?;
    let (artifact, reused) = import(&layout, index["manifests"][0]["digest"].as_str().unwrap())?;
    assert!(reused.is_empty());
    artifact.mounts()?;
    let mut body = serde_json::to_vec(&artifact)?;
    body.push(b'\n');
    let header = body.len();
    artifact.send_layers(&mut body)?;
    let pod = root.join("pod");
    let published = pod.join("runs/opensandbox/oci");
    assert!(transfer(&pod, &sid, "rl-other", &body)?.is_none());
    let mut oversized = body[..header].to_vec();
    oversized.extend_from_slice(&u32::MAX.to_be_bytes());
    assert!(transfer(&pod, &sid, &sid, &oversized)?.is_none());
    assert!(transfer(&pod, &sid, &sid, &body[..body.len() - 1])?.is_none());
    // 依赖层已经传完后再破坏应用层的真实内容，不能留下半份缓存。
    let pos = body
        .windows(marker.len())
        .position(|v| v == marker.as_bytes())
        .unwrap();
    body[pos] ^= 1;
    assert!(transfer(&pod, &sid, &sid, &body)?.is_none());
    assert!(!published.exists());
    body[pos] ^= 1;
    assert_eq!(
        transfer(&pod, &sid, &sid, &body)?.unwrap(),
        artifact.digest.as_bytes()
    );
    assert!(transfer(&pod, &sid, &sid, &body)?.is_none());
    for layer in artifact.layers {
        let dir = published.join(sha(&layer.diff_id)?);
        assert_eq!(tree(&dir)?, layer.tree_digest);
        fs::remove_dir_all(cache(&layer.diff_id)?)?;
    }
    Ok(())
}
