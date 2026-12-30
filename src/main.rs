#[path = "../tests/acceptance/mod.rs"]
mod acceptance;
mod admin;
mod artifact;
mod auth;
mod billing;
mod browser;
mod builds;
mod catalog;
mod cells;
mod checkpoint;
mod cli;
mod console;
#[cfg(test)]
#[path = "../tests/integration/db_tests.rs"]
mod db_tests;
mod desktop;
mod disk;
mod distribution;
mod domains;
mod e2b;
mod engine;
#[cfg(test)]
#[path = "../tests/integration/engine_tests.rs"]
mod engine_tests;
mod exporter;
mod filetools;
mod gateway;
mod governance;
mod hotmount;
mod identity;
mod image_cache;
mod key_scope;
mod launch;
mod lifecycle;
mod mailer;
mod mcp;
mod model;
mod node_identity;
mod observe;
mod oci;
mod oncall;
mod otlp;
mod outbound;
mod placement;
mod pools;
mod port_grants;
mod pressure;
mod prewarm;
mod quota;
mod recovery;
mod resize;
mod resources;
mod retained;
mod runtime_logs;
mod s3;
mod scheduler;
mod service;
mod ssh_worker;
mod storage;
mod store;
mod subtasks;
mod team_api;
mod template_api;
mod trace;
mod worker;
mod workspace;
#[tokio::main(worker_threads = 3)]
async fn main() -> anyhow::Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    // 无状态副本只能前台提供 API，避免意外落盘。
    if store::stateless_api() {
        anyhow::ensure!(
            std::env::args_os().skip(1).eq(["serve"]),
            "OPENSANDBOX_STATELESS_API=1 仅支持 opensandbox serve"
        );
    }
    // 拒绝过期配置，避免在错误的宿主机执行。
    if let Ok(backend) = std::env::var("OPENSANDBOX_EXECUTOR") {
        anyhow::ensure!(backend == "local", "未知的执行后端");
    }
    if std::env::args().nth(1).as_deref() == Some("worker-add") {
        return ssh_worker::command(&std::env::args().skip(2).collect::<Vec<_>>()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("artifact") {
        return artifact::command(&std::env::args().skip(2).collect::<Vec<_>>()).await;
    }
    // stdio 的标准输出只允许 JSON-RPC，不能混入控制面的日志。
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return mcp::stdio().await;
    }
    // 导入、发布和验签的标准输出是脚本读取的结果，结构化日志单独写入 stderr。
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "opensandbox=info".into()),
        )
        .init();
    if std::env::args().nth(1).as_deref() == Some("distribution") {
        return distribution::command(&std::env::args().skip(2).collect::<Vec<_>>()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("oci-pack") {
        return oci::pack(&std::env::args().skip(2).collect::<Vec<_>>());
    }
    if std::env::args().nth(1).as_deref() == Some("checkpoint-keys") {
        checkpoint::command(&std::env::args().skip(2).collect::<Vec<_>>())?;
        return Ok(());
    }
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("oci-import" | "oci-migrate")
    ) {
        return oci::publish(&std::env::args().skip(1).collect::<Vec<_>>()).await;
    }
    if let Some(role @ ("worker" | "serve" | "exporter")) = std::env::args().nth(1).as_deref() {
        return cli::foreground(role).await;
    }
    if std::env::args().nth(1).as_deref() == Some("accept") {
        return acceptance::suite().await;
    }
    if std::env::args().nth(1).as_deref() == Some("clean-test") {
        return acceptance::clean().await;
    }
    if std::env::args().nth(1).as_deref() == Some("drill-test") {
        return acceptance::recovery::run().await;
    }
    cli::manage(&std::env::args().nth(1).unwrap_or_else(|| "status".into())).await
}
