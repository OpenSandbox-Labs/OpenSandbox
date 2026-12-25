//! 规则只在可信 Worker 解密，客体通过隔离回环配对，不授予宿主网络。
#[cfg(all(test, target_os = "linux"))]
mod git_test;
mod m2m;
pub(crate) mod meter;
pub(crate) mod policy;
mod proxy;
mod resign;
mod tls;
use crate::{engine::Engine, model::*, store::Store};
use serde_json::{Value as V, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinHandle,
    time::timeout,
};

pub async fn configure(
    identity: Option<&str>,
    st: &Store,
    team: &str,
    old: &V,
    body: &V,
    create: bool,
) -> Result<V> {
    let net = if create { &body["network"] } else { body };
    if !net.is_null() && !net.is_object() {
        return Err(Fault::bad("network 应为对象"));
    }
    if !net["egressProxy"].is_null() || !net["httpsPorts"].is_null() {
        return Err(Fault::bad("不支持自定义代理或端口协议"));
    }
    let mut out = if create {
        crate::catalog::network(net)?
    } else {
        old.clone()
    };
    let enable = body
        .get("allow_internet_access")
        .or_else(|| body.get("allowInternetAccess"))
        .or_else(|| net.get("allowInternetAccess"));
    if let Some(flag) = net.get("workspaceServices") {
        if !create || !flag.is_boolean() {
            return Err(Fault::bad("workspaceServices 仅创建时支持布尔值"));
        }
        out["workspaceServices"] = flag.clone();
    }
    let specified = net["workspaceServices"] == true
        || enable.is_some()
        || ["allowOut", "denyOut", "rules", meter::UP, meter::DOWN]
            .iter()
            .any(|k| net.get(k).is_some());
    // 热更新只替换 TCP/UDP 白名单，不允许绕过创建时的代理、DNS 或限流边界。
    if !create && let Some(patch) = net.get("transparent") {
        if old.get("transparent").is_none()
            || specified
            || !patch.as_object().is_some_and(|m| {
                !m.is_empty() && m.keys().all(|k| matches!(k.as_str(), "tcp" | "udp"))
            })
        {
            return Err(Fault::bad("请单独更新已有透明网络的 tcp 或 udp 目标"));
        }
        for proto in ["tcp", "udp"] {
            if let Some(items) = patch.get(proto) {
                out["transparent"][proto] = items.clone();
            }
        }
        policy::transparent(&out["transparent"]).map_err(Fault::bad)?;
        return Ok(out);
    }
    if !create && old.get("transparent").is_some() && old["_proxy"] != true {
        return Err(Fault::bad("原生网络未启用代理"));
    }
    if let Some(raw) = net.get("transparent") {
        if specified && raw["proxy"] != true {
            return Err(Fault::bad("透明网络不能与代理配置并用"));
        }
        policy::transparent(raw).map_err(Fault::bad)?;
        out["transparent"] = raw.clone();
    }
    if !specified && net["transparent"]["proxy"] != true {
        return Ok(out);
    }
    if !create && old["_proxy"] != true {
        out["_lateProxy"] = json!(true);
    }
    if create || old["_proxy"] != true {
        out["denyOut"] = json!([]);
        out["allowInternetAccess"] = json!(false);
    }
    out["_proxy"] = json!(true);
    if let Some(enabled) = enable {
        out["allowInternetAccess"] = enabled.clone();
    }
    for k in ["allowOut", "denyOut", "rules", meter::UP, meter::DOWN] {
        if let Some(v) = net.get(k) {
            out[k] = v.clone();
        }
    }
    policy::validate(&out).map_err(Fault::bad)?;
    if let Some(rules) = out.as_object_mut().unwrap().remove("rules") {
        out["_m2m"] = m2m::bind(st, team, identity, &rules).await?;
        out["_refs"] = providers(st, team, identity, &rules).await?;
        out["_sealed"] = json!(hex::encode(crate::pools::seal(
            st,
            &format!("network-{team}"),
            &rules.to_string()
        )?));
    }
    Ok(out)
}
pub fn public(net: &V) -> V {
    let mut out = net.clone();
    if let Some(m) = out.as_object_mut() {
        m.retain(|k, _| !k.starts_with('_') && k != "rules" && k != "allowInternetAccess");
    }
    out
}
fn open(st: &Store, team: &str, mut net: V) -> Result<V> {
    if let Some(cipher) = net["_sealed"].as_str() {
        let bytes = hex::decode(cipher).map_err(|_| Fault::busy())?;
        net["rules"] =
            serde_json::from_str(&crate::pools::open(st, &format!("network-{team}"), &bytes)?)?;
    }
    Ok(net)
}

// 仅缓存可重建的转发管道。按会话代际隔离，暂停或重新调度时关闭旧通道。
#[derive(Default)]
pub struct Bridges(Mutex<HashMap<String, Bridge>>);
struct Bridge {
    generation: u64,
    task: JoinHandle<()>,
    ready: tokio::sync::watch::Receiver<bool>,
}
impl Bridges {
    pub fn stop(&self, id: &str) {
        if let Some(bridge) = self.0.lock().unwrap().remove(id) {
            bridge.task.abort();
        }
    }
    // 等到客体确认证书已落盘，避免首条 curl 抢在桥接握手前发起请求。
    pub async fn ready(&self, e: &Engine, st: &Store, s: &Session) -> Result<()> {
        self.ensure(e, st, s);
        let mut ready = self
            .0
            .lock()
            .unwrap()
            .get(&s.id)
            .map(|bridge| bridge.ready.clone())
            .ok_or_else(Fault::busy)?;
        timeout(Duration::from_secs(12), ready.wait_for(|v| *v))
            .await
            .map_err(|_| Fault::busy())?
            .map_err(|_| Fault::busy())?;
        Ok(())
    }
    pub fn ensure(&self, e: &Engine, st: &Store, s: &Session) {
        if s.cfg.network["_proxy"] != true || s.state != "running" || s.light_sleep {
            return;
        }
        let mut all = self.0.lock().unwrap();
        all.retain(|_, bridge| !bridge.task.is_finished());
        if let Some(bridge) = all.get(&s.id) {
            if bridge.generation == s.generation {
                return;
            }
            bridge.task.abort();
        }
        let (e, st, id, team, generation) = (
            e.clone(),
            st.clone(),
            s.id.clone(),
            s.team.clone(),
            s.generation,
        );
        let late = s.cfg.network["_lateProxy"] == true;
        let (signal, ready) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            if late {
                // 未配置出网的实例不预占代理线程。恢复旧检查点时也按需重新打开监听。
                let (engine, sid) = (e.clone(), id.clone());
                let started = tokio::task::spawn_blocking(move || {
                    engine.rpc(&sid, &json!({"op":"start_outbound"}))
                })
                .await;
                if !matches!(started, Ok(Ok(reply)) if reply["ok"] == true) {
                    return;
                }
            }
            let Ok(ca) = tls::Ca::new() else { return };
            let ca = Arc::new(ca);
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                while tasks.try_join_next().is_some() {}
                if tasks.len() >= 7 {
                    tasks.join_next().await;
                    continue;
                }
                let Ok(mut child) = e.port_stream(&id, 18762).await else {
                    return;
                };
                let mut input = child.stdin.take().unwrap();
                let mut output = child.stdout.take().unwrap();
                let Ok(pem) = ca.pem() else { return };
                if input.write_u32(pem.len() as u32).await.is_err()
                    || input.write_all(&pem).await.is_err()
                    || !matches!(
                        timeout(Duration::from_secs(8), output.read_u8()).await,
                        Ok(Ok(1))
                    )
                {
                    return;
                }
                signal.send_replace(true);
                if !matches!(output.read_u8().await, Ok(2)) {
                    return;
                }
                // 以数据库中最新配置判断每次新请求，不信任客体声明的身份、地址或授权。
                let Ok(current) = st.get(&team, &id).await else {
                    return;
                };
                if current.generation != generation
                    || current.state != "running"
                    || current.node != st.node
                {
                    return;
                }
                let Ok(mut net) = open(&st, &team, current.cfg.network) else {
                    return;
                };
                if materialize(&st, &team, &mut net).await.is_err() {
                    continue;
                }
                let issuer = ca.clone();
                let session = (st.clone(), team.clone(), id.clone());
                tasks.spawn(async move {
                    let _ = timeout(
                        Duration::from_secs(3600),
                        proxy::serve(tokio::io::join(output, input), net, &issuer, session),
                    )
                    .await;
                    let _ = timeout(Duration::from_secs(2), child.wait()).await;
                });
            }
        });
        all.insert(
            s.id.clone(),
            Bridge {
                generation,
                task,
                ready,
            },
        );
    }
}

// 仅绑定工作区内已有密钥的不可变 ID。删除后立即拒绝后续请求，重建同名密钥不会继承权限。
const PROVIDER: &str = "${fc.sandbox.identity.apiKey:";
async fn providers(st: &Store, team: &str, identity: Option<&str>, rules: &V) -> Result<V> {
    let mut refs = json!({});
    for (target, list) in rules
        .as_object()
        .ok_or_else(|| Fault::bad("无效的出网规则"))?
    {
        if target == resign::RULE || target == "@fc.sandbox.identity" {
            continue;
        }
        for text in list[0]["transform"]["headers"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.values())
            .filter_map(V::as_str)
        {
            if !text.contains("${fc.sandbox.") || text.contains("${fc.sandbox.identity.oauth.m2m:")
            {
                continue;
            }
            let key = text
                .strip_prefix("Bearer ")
                .or_else(|| text.strip_prefix("Token "))
                .unwrap_or(text)
                .strip_prefix(PROVIDER)
                .and_then(|v| v.strip_suffix('}'))
                .ok_or_else(|| Fault::bad("不支持该凭证引用"))?;
            let agent = identity.ok_or_else(Fault::denied)?;
            if target
                .split(':')
                .next()
                .unwrap_or("")
                .parse::<std::net::Ipv4Addr>()
                .is_ok()
                || agent.contains("--")
                || key.contains("--")
            {
                return Err(Fault::bad("托管凭证需要域名、身份名与提供商名称"));
            }
            let alias = format!("{}--{}", name(agent)?, name(key)?);
            let credential = st.item(team, "secret", name(&alias)?).await?;
            if credential["_m2m"] == true {
                return Err(Fault::denied());
            }
            refs[key] = credential["id"].clone();
        }
    }
    Ok(refs)
}
async fn materialize(st: &Store, team: &str, net: &mut V) -> Result<()> {
    if net["_m2m"].as_object().is_some_and(|v| !v.is_empty()) {
        m2m::materialize(st, team, net).await?;
    }
    let Some(refs) = net["_refs"].as_object().cloned() else {
        return Ok(());
    };
    for (provider, uid) in refs {
        let uid = uid.as_str().ok_or_else(Fault::denied)?;
        let row = st.item(team, "secret", uid).await?;
        if row["id"] != uid || row["_m2m"] == true {
            return Err(Fault::denied());
        }
        let bytes =
            hex::decode(row["_cipher"].as_str().unwrap_or("")).map_err(|_| Fault::busy())?;
        let value = crate::pools::open(st, uid, &bytes)?;
        let pattern = format!("{PROVIDER}{provider}}}");
        for list in net["rules"].as_object_mut().unwrap().values_mut() {
            for field in list[0]["transform"]["headers"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                if field == &pattern {
                    *field = json!(value)
                } else if field == &format!("Token {pattern}") {
                    *field = json!(format!("Token {value}"))
                } else if field == &format!("Bearer {pattern}") {
                    *field = json!(format!("Bearer {value}"))
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    !ip.is_loopback() && proxy::public(ip)
}
