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
    let mut sandbox = client
        .create("base", Duration::from_secs(300), None)
        .await?
        .data;
    // 中途断言失败也先清理本次创建的实例。
    let result = exercise(&mut sandbox).await;
    sandbox.destroy().await?;
    result
}
