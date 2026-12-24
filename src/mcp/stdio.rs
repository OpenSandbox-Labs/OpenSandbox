//! stdio 只负责换帧，不接触 PostgreSQL、Redis、宿主文件或 Worker 凭据。
use super::{VERSION, error};
use crate::{model::MAX_BODY, store};
use anyhow::{Context, ensure};
use serde_json::Value as V;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::task::JoinSet;
use url::Url;

pub async fn stdio() -> anyhow::Result<()> {
    let url = Url::parse(&store::env_or(
        "OPENSANDBOX_MCP_URL",
        &format!("{}/mcp", store::url(store::api_port())),
    ))?;
    ensure!(
        (url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/mcp",
        "OPENSANDBOX_MCP_URL 必须为 HTTPS 或本机回环 /mcp 地址"
    );
    let key = std::env::var("E2B_API_KEY").context("缺少 E2B_API_KEY")?;
    ensure!(!key.is_empty(), "缺少 E2B_API_KEY");
    let client = store::http();
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut processing = JoinSet::<Option<V>>::new();
    let mut eof = false;
    // 等待与终止可能同时来自同一个客户端，不能让一个等待请求堵住后续输入。
    let mut line = vec![];
    while !eof || !processing.is_empty() {
        let mut reader = (&mut input).take((MAX_BODY + 2 - line.len()) as u64);
        tokio::select! {
            n=reader.read_until(b'\n',&mut line), if !eof && processing.len()<32=>{
                eof=n?==0;
                if line.is_empty() {continue;}
                ensure!(line.len()<=MAX_BODY+1,"MCP 消息过大");
                let msg=std::mem::take(&mut line);
                let request=client.post(url.clone()).header("x-api-key",&key)
                    .header("accept","application/json, text/event-stream")
                    .header("mcp-protocol-version",VERSION).header("content-type","application/json");
                processing.spawn(async move {
                    let id=serde_json::from_slice::<V>(&msg).ok().and_then(|v| v.get("id").cloned());
                    let response=match request.body(msg).send().await {
                        Ok(r) if r.status().as_u16()==202=>return None,
                        Ok(r)=>r.json::<V>().await.ok().filter(|v| v["jsonrpc"]=="2.0"),
                        Err(_)=>None,
                    };
                    response.or_else(|| id.map(|id| error(&id,-32000,"MCP 服务未确认结果，请检查凭据及任务状态，切勿重放")))
                });
            }
            reply=processing.join_next(),if !processing.is_empty()=>{
                if let Some(v)=reply.unwrap()? {
                    let mut bytes=serde_json::to_vec(&v)?;
                    bytes.push(b'\n');
                    output.write_all(&bytes).await?;
                    output.flush().await?;
                }
            }
        }
    }
    Ok(())
}
