# Rust SDK

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](sdk.md)

使用 Rust 1.95 或更高版本，检出本仓库。[SDK](../sdk/rust/) 依赖同一仓库中的[客户端](../client/)完成认证、TLS 和 Connect 消息封装。请保留两者的相对位置，在应用的 Cargo.toml 中按检出目录调整路径。

发布后可在应用目录直接执行 `cargo add opensandbox-sdk`，无需检出源码。以下为本地开发配置。

```toml
[dependencies]
opensandbox-sdk = { path = "../OpenSandbox/sdk/rust" }
tokio = { version = "1", features = ["rt", "macros"] }
```

将 `OPENSANDBOX_URL` 设为 API 服务地址，例如 `http://127.0.0.1:18789`。访问非回环地址时使用 HTTPS。通过密钥管理服务提供 `E2B_API_KEY`，如需自定义证书，可将 `OPENSANDBOX_CA_CERT` 指向 PEM 证书包。

```rust
use opensandbox_sdk::{Client, Result, Sandbox};
use std::time::Duration;

async fn work(s: &mut Sandbox) -> Result<()> {
    s.write("input.txt", b"hello\n".to_vec()).await?;
    let out = s.run(&["/bin/sh", "-c", "cat input.txt"], Duration::from_secs(10)).await?;
    println!("{} exit={}", out.request_id, out.data.exit_code);
    s.pause().await?;
    s.resume().await?;
    let file = s.read("input.txt").await?;
    println!("{}", String::from_utf8_lossy(&file.data));
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let client = Client::from_env()?;
    let mut s = client.create("base", Duration::from_secs(300), None).await?.data;
    let result = work(&mut s).await;
    let cleanup = s.destroy().await;
    result?;
    cleanup?;
    Ok(())
}
```

保存 `s.id()`，即可在其他进程中用 `client.resume(id)` 恢复或用 `client.destroy(id)` 释放。丢弃句柄后，沙箱会保留到主动删除或租约到期。单文件最多写入 1 MiB。命令参数直接传递，两个输出流均为字节。命令退出码非零时，协议请求仍可成功。

租约以整秒计，命令截止时间精确到毫秒。HTTP 超时覆盖整个请求，默认 120 秒。请将 `OPENSANDBOX_HTTP_TIMEOUT_SECS` 设得比最长命令或检查点操作更长。错误包含原因，并在可用时提供 HTTP 状态码和请求 ID。超时后操作可能仍在运行，重试前先查状态。重试同一次创建时，第三个参数传入相同的唯一幂等键，其他操作不得复用。

## 验证

拉取依赖后，从仓库根目录执行离线单元测试。第二条命令使用已配置的 API 运行[在线测试](../tests/sdk/live.rs)，创建一个短期沙箱，验证二进制传输、命令输出和退出码、无效超时、远端错误信息、暂停、恢复和删除。

```sh
cargo test --manifest-path sdk/rust/Cargo.toml --locked --lib
cargo test --manifest-path sdk/rust/Cargo.toml --locked --test live -- --ignored
```
