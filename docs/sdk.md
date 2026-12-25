# Rust SDK

[Home](../README.md) · [Documentation](README.md) · [简体中文](sdk.zh-CN.md)

Use Rust 1.95 or later and a checkout of this repository. The [SDK crate](../sdk/rust/) uses the sibling [client crate](../client/) for authentication, TLS, and Connect framing. Keep both directories together. In your application's Cargo.toml, adjust the relative path to the checkout.

Once published, run `cargo add opensandbox-sdk` without a checkout. For local development use the following configuration.

```toml
[dependencies]
opensandbox-sdk = { path = "../OpenSandbox/sdk/rust" }
tokio = { version = "1", features = ["rt", "macros"] }
```

Set `OPENSANDBOX_URL` to the API origin, for example `http://127.0.0.1:18789`. Use HTTPS outside loopback. Supply `E2B_API_KEY` through your secret manager and optionally set `OPENSANDBOX_CA_CERT` to a PEM certificate bundle.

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

Save `s.id()` to resume from another process with `client.resume(id)` or release with `client.destroy(id)`. Dropping a handle leaves the sandbox alive until deletion or lease expiry. Writes accept up to 1 MiB per file. Command arguments are passed directly. Both output streams are bytes, and a nonzero exit code is a successful protocol response.

The lease uses whole seconds. Command deadlines use millisecond precision. The HTTP timeout covers the entire request and defaults to 120 seconds. Set `OPENSANDBOX_HTTP_TIMEOUT_SECS` above the longest expected command or checkpoint time. Errors carry a reason and, when available, HTTP status and request ID. A timeout can leave the operation running. Check its state before retrying. For create retries pass the same unique idempotency key as the third argument for that operation only.

## Verification

From the checkout root, run the offline unit test after fetching dependencies. The second command runs [the live test](../tests/sdk/live.rs) with your configured API and creates one short-lived sandbox. It checks binary transfers, command output and exit status, invalid timeouts, remote error metadata, pause, resume and deletion.

```sh
cargo test --manifest-path sdk/rust/Cargo.toml --locked --lib
cargo test --manifest-path sdk/rust/Cargo.toml --locked --test live -- --ignored
```
