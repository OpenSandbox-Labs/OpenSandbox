//! 可在任意目录运行。只需要 OPENSANDBOX_URL、E2B_API_KEY 和可选的私有根证书。
use opensandbox_client::{Client, Error, Result, Sandbox};
use serde_json::{Value, json};

async fn count_lines(client: &Client, sandbox: &Sandbox) -> Result<Value> {
    sandbox
        .upload("items.txt", b"120\n80\n60\n".to_vec())
        .await?;
    let command = sandbox
        .exec(&["/bin/sh", "-c", "wc -l < items.txt > count.txt"], 15000)
        .await?;
    if command.data["exitCode"] != 0 {
        return Err(Error::local("command", "统计命令失败"));
    }
    client.pause(sandbox.id()).await?;
    let resumed = client.connect(sandbox.id()).await?.data;
    let file = resumed.download("count.txt").await?;
    Ok(json!({
        "sandboxID": sandbox.id(),
        "requestID": file.request_id,
        "count": String::from_utf8_lossy(&file.data).trim(),
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let client = Client::from_env()?;
    let sandbox = client.create("base", 120, None).await?.data;
    // 命令或传输失败也要尝试释放，并优先报告原始失败。
    let result = count_lines(&client, &sandbox).await;
    let cleanup = client.kill(sandbox.id()).await;
    let output = result?;
    cleanup?;
    println!("{output}");
    Ok(())
}
