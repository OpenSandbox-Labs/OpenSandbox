//! Live test using only a fresh, short-lived sandbox.
use opensandbox_sdk::{Client, Sandbox};
use std::{error::Error, time::Duration};
type TestResult = Result<(), Box<dyn Error>>;

async fn exercise(s: &mut Sandbox) -> TestResult {
    let id = s.id().to_owned();
    let data = vec![0, 255, 1, 128];
    s.write("sdk.bin", data.clone()).await?;
    let timeout = Duration::from_secs(20);
    let command = s
        .run(
            &[
                "/bin/sh",
                "-c",
                "cat sdk.bin; printf diagnostic >&2; exit 7",
            ],
            timeout,
        )
        .await?;
    if command.request_id.is_empty()
        || command.data.stdout != data
        || command.data.stderr != b"diagnostic"
        || command.data.exit_code != 7
    {
        return Err("command output mismatch".into());
    }
    if !matches!(s.run(&["true"],Duration::ZERO).await,Err(e) if e.reason=="input") {
        return Err("zero command timeout accepted".into());
    }
    if !matches!(s.read("does-not-exist-sdk").await,Err(e) if e.status.is_some() && e.request_id.is_some())
    {
        return Err("missing remote error metadata".into());
    }
    // 通过新句柄按 ID 恢复，验证调用者无需保留原会话的令牌。
    s.pause().await?;
    let restored = Client::from_env()?.resume(&id).await?.data;
    if restored.id() != id || restored.read("sdk.bin").await?.data != data {
        return Err("reconnect by ID failed".into());
    }
    restored.pause().await?;
    s.resume().await?;
    if s.id() != id || s.read("sdk.bin").await?.data != data {
        return Err("file or identity changed across resume".into());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires OPENSANDBOX_URL and E2B_API_KEY"]
async fn lifecycle() -> TestResult {
    let client = Client::from_env()?;
    if std::env::var("OPENSANDBOX_IMPORT_CONTRACT").as_deref() == Ok("1") {
        let job = client
            .import_image("py", "python:3.12-slim", serde_json::json!({"prewarm":1}))
            .await?;
        let ready = client
            .wait_import(job.data["id"].as_str().unwrap(), Duration::from_secs(20))
            .await?;
        assert_eq!(ready.data["templateID"], "tpl-one");
        let local = client
            .upload_image("local", vec![0, 255], serde_json::json!({}))
            .await?;
        assert_eq!(local.data["id"], "imp-two");
        let upload =
            || client.upload_image("parts", vec![0, 255, 128], serde_json::json!({"prewarm":1}));
        assert_eq!(upload().await?.data["id"], "imp-three");
        assert!(upload().await.is_err());
    }
    if let Ok(path) = std::env::var("OPENSANDBOX_TEST_ARCHIVE") {
        let job = client
            .upload_image("rust-import", std::fs::read(path)?, serde_json::json!({}))
            .await?;
        let ready = client
            .wait_import(job.data["id"].as_str().unwrap(), Duration::from_secs(300))
            .await?;
        assert!(ready.data["templateID"].is_string());
    }
    let (mut sandbox, first) = client
        .create_and_run(
            "base",
            Duration::from_secs(300),
            &["/bin/sh", "-c", "printf ready; exit 3"],
            Duration::from_secs(30),
        )
        .await?
        .data;
    // 中途断言失败也先清理本次创建的实例。
    let result = match first {
        Ok(out) if out.exit_code == 3 && out.stdout == b"ready" => exercise(&mut sandbox).await,
        _ => Err("first command mismatch".into()),
    };
    sandbox.destroy().await?;
    result
}

async fn exercise_git(s: &Sandbox) -> TestResult {
    let git = s.git();
    let init = s
        .run(
            &["git", "init", "-b", "main", "repo"],
            Duration::from_secs(20),
        )
        .await?;
    if init.data.exit_code != 0 {
        return Err("git init failed".into());
    }
    let path = "repo/data.bin";
    s.write(path, b"base".to_vec()).await?;
    git.commit("initial", "repo").await?;
    git.branch("feature", "repo").await?;
    let mut branches = git.branches("repo").await?.data;
    branches.sort();
    if branches != ["feature", "main"] {
        return Err("unexpected branches".into());
    }
    s.write(path, vec![0, 255]).await?;
    let patch = git.diff("repo").await?.data;
    s.write(path, b"base".to_vec()).await?;
    git.apply(&patch, "repo").await?;
    if s.read(path).await?.data != [0, 255] {
        return Err("binary patch mismatch".into());
    }
    git.commit("binary change", "repo").await?;
    let log = git.log("repo", 2).await?.data;
    let lines: Vec<_> = log.lines().collect();
    if !git.diff("repo").await?.data.is_empty()
        || lines.len() != 2
        || !lines[0].ends_with(" binary change")
        || !lines[1].ends_with(" initial")
    {
        return Err("unexpected commit state".into());
    }
    git.checkout("main", "repo").await?;
    if s.read(path).await?.data != b"base" {
        return Err("checkout mismatch".into());
    }
    if git.checkout("missing", "repo").await.is_ok()
        || git.apply(b"invalid patch", "repo").await.is_ok()
    {
        return Err("invalid operation accepted".into());
    }
    if let Ok(url) = std::env::var("OPENSANDBOX_GIT_CLONE_URL")
        && !url.is_empty()
    {
        git.clone(&url, "remote").await?;
        if git.log("remote", 1).await?.data.is_empty() {
            return Err("empty clone".into());
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires OPENSANDBOX_URL and E2B_API_KEY"]
async fn git_roundtrip() -> TestResult {
    let client = Client::from_env()?;
    let remote = std::env::var("OPENSANDBOX_GIT_CLONE_URL").unwrap_or_default();
    let network = if remote.is_empty() {
        serde_json::Value::Null
    } else {
        // 仅允许本次测试仓库的确切域名，不放行通配符或其他主机。
        let authority = remote
            .strip_prefix("https://")
            .ok_or("expected HTTPS")?
            .split('/')
            .next()
            .unwrap_or_default();
        let host = match authority.split_once(':') {
            Some((host, port)) => {
                port.parse::<u16>()?;
                host
            }
            None => authority,
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return Err("invalid repository host".into());
        }
        serde_json::json!({"allowOut":[host]})
    };
    let sandbox = client
        .create_with_network("base", Duration::from_secs(300), None, network)
        .await?
        .data;
    let result = exercise_git(&sandbox).await;
    sandbox.destroy().await?;
    result
}
