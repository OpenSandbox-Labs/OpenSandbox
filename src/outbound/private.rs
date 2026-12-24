//! 仅向双向选择加入的工作区实例提供只读 HTTP。调用方身份由已配对的端口桥决定。
use super::*;
use crate::{model, service};
use serde_json::json;

fn published(s: &model::Session) -> bool {
    s.state == "running"
        && s.deadline > now()
        && !s.light_sleep
        && !s.cfg.trial
        && s.cfg.warm.is_none()
        && s.cfg.exclusive.is_empty()
        && s.cfg.network["workspaceServices"] == true
}

pub(super) async fn request(
    (st, team, source): &Session,
    net: &Value,
    req: Request<Incoming>,
    host: &str,
    port: u16,
) -> Result<Response<Body>, u16> {
    if net["workspaceServices"] != true
        || req.method() != Method::GET
        || req.uri().scheme_str() != Some("http")
        || host_header(&req, 80)
            .as_ref()
            .is_none_or(|(h, p)| h != host || *p != port)
    {
        return Err(403);
    }
    let path = req.uri().path_and_query().map_or("/", |v| v.as_str());
    if host == "services.sandbox.internal" {
        if port != 80 || path != "/" {
            return Err(404);
        }
        let services:Vec<_>=st.list(Some(team),None).await.map_err(|_|503u16)?
            .into_iter().filter(|s|s.id!=*source && published(s) && s.cfg.network["allowedPorts"].as_array().is_some_and(|p|!p.is_empty()))
            .map(|s|json!({"sandboxID":s.id,"host":format!("{}.sandbox.internal",s.id),"ports":s.cfg.network["allowedPorts"]})).collect();
        return Ok(Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!(services).to_string()))
            .unwrap());
    }
    // 不接受租户参数。即使猜中另一个工作区的实例号，数据库查询也只能命中当前工作区。
    let sid = host.strip_suffix(".sandbox.internal").ok_or(404u16)?;
    if !model::safe_id(sid) || sid == source {
        return Err(404);
    }
    let target = st.get(team, sid).await.map_err(|_| 404u16)?;
    if !published(&target) || !service::allowed(&target.cfg.network, port) {
        return Err(404);
    }
    let (stream, generation) = service::connect_private(st, &target, port, &id("internal"), true)
        .await
        .map_err(|_| 502u16)?;
    if generation != target.generation {
        return Err(409);
    }
    // 重建只读请求，不透传代理身份、用户 Cookie 或公网凭证。目标 Worker 再查 ACL 并监听撤权。
    let request = Request::get(path)
        .header(header::HOST, format!("127.0.0.1:{port}"))
        .header(header::CONNECTION, "close")
        .body(Body::empty())
        .map_err(|_| 400u16)?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| 502u16)?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let response = sender.send_request(request).await.map_err(|_| 502u16)?;
    let mut builder = Response::builder().status(response.status());
    if let Some(value) = response.headers().get(header::CONTENT_TYPE) {
        builder = builder.header(header::CONTENT_TYPE, value);
    }
    let bytes = axum::body::to_bytes(Body::new(response.into_body()), 1024 * 1024)
        .await
        .map_err(|_| 502u16)?;
    super::super::meter::charge(
        &(st.clone(), team.clone(), source.clone()),
        net,
        false,
        bytes.len(),
    )
    .await
    .map_err(|_| 503u16)?;
    builder.body(Body::from(bytes)).map_err(|_| 502u16)
}
