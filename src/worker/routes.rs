//! Worker 宿主只能来自部署配置。节点标识和端口来自调度事务或既有会话的注册记录。
use super::Endpoint;
use crate::model::{Fault, Result, safe_id};
use serde::de::{Deserializer, MapAccess, Visitor};
use std::{collections::HashMap, env, net::Ipv4Addr, sync::OnceLock};

struct Routes(Option<HashMap<String, String>>);
static ROUTES: OnceLock<Result<Routes>> = OnceLock::new();

fn invalid() -> Fault {
    Fault::worker("执行进程路由配置无效")
}

fn host(value: &str) -> bool {
    if value.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    // 拒绝缩写、八进制等会被 URL 解析器改写成其他地址的 IPv4 表示法，也不接受端口、路径和用户信息。
    let name = value.strip_suffix('.').unwrap_or(value);
    name.len() <= 253
        && name.split('.').all(|part| {
            (1..=63).contains(&part.len())
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && matches!(url::Host::parse(value), Ok(url::Host::Domain(_)))
}

// 普通 HashMap 反序列化会让最后一个重复键覆盖前一个。路由冲突时不能猜测哪台机器应接收任务正文。
struct RouteTable;
impl<'de> Visitor<'de> for RouteTable {
    type Value = HashMap<String, String>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("节点到主机的映射")
    }
    fn visit_map<M: MapAccess<'de>>(
        self,
        mut entries: M,
    ) -> std::result::Result<Self::Value, M::Error> {
        let mut table = HashMap::new();
        while let Some((node, name)) = entries.next_entry::<String, String>()? {
            if !safe_id(&node) || !host(&name) || table.insert(node, name).is_some() {
                return Err(serde::de::Error::custom("无效或重复的路由"));
            }
        }
        Ok(table)
    }
}

impl Routes {
    fn parse(raw: Option<&str>, required: bool) -> Result<Self> {
        let Some(raw) = raw else {
            return if required {
                Err(Fault::worker("无状态 API 必须配置执行进程路由"))
            } else {
                Ok(Self(None))
            };
        };
        let mut input = serde_json::Deserializer::from_str(raw);
        let map = input.deserialize_map(RouteTable).map_err(|_| invalid())?;
        if map.is_empty() || input.end().is_err() {
            return Err(invalid());
        }
        Ok(Self(Some(map)))
    }

    fn origin(&self, node: &str, port: i32) -> Result<String> {
        let port = u16::try_from(port)
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(invalid)?;
        let Some(routes) = &self.0 else {
            return Ok(crate::store::url(port));
        };
        let name = routes
            .get(node)
            .ok_or_else(|| Fault::worker("执行进程缺少部署路由"))?;
        Ok(format!("http://{name}:{port}"))
    }
}

fn routes() -> Result<&'static Routes> {
    // 进程启动时固定路由，非法配置和缺少节点均不得降级为回环，也不向调用者回显服务地址。
    ROUTES
        .get_or_init(|| {
            let value = env::var_os("OPENSANDBOX_WORKER_ROUTES");
            let raw = value
                .as_ref()
                .map(|v| v.to_str().ok_or_else(invalid))
                .transpose()?;
            Routes::parse(raw, crate::store::stateless_api())
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) fn validate_routes() -> anyhow::Result<()> {
    routes()?;
    Ok(())
}

pub(super) fn bind_address() -> anyhow::Result<Ipv4Addr> {
    match env::var("OPENSANDBOX_WORKER_BIND") {
        Err(env::VarError::NotPresent) => Ok(Ipv4Addr::LOCALHOST),
        Ok(raw) => raw
            .parse()
            .map_err(|_| anyhow::anyhow!("OPENSANDBOX_WORKER_BIND 必须为 IPv4 监听地址")),
        Err(_) => anyhow::bail!("OPENSANDBOX_WORKER_BIND 必须为 IPv4 监听地址"),
    }
}

impl Endpoint {
    pub(crate) fn registered(node: &str, port: i32, instance: String) -> Result<Self> {
        Ok(Self {
            origin: routes()?.origin(node, port)?,
            instance,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_requires_an_exact_registered_node() {
        assert_eq!(
            Routes::parse(None, false)
                .unwrap()
                .origin("one", 18790)
                .unwrap(),
            "http://127.0.0.1:18790"
        );
        assert!(Routes::parse(None, true).is_err());
        let config = r#"{"one":"opensandbox-worker","two":"worker-2.sandbox.svc.cluster.local","three":"127.0.0.2"}"#;
        for required in [false, true] {
            let routes = Routes::parse(Some(config), required).unwrap();
            assert_eq!(
                routes.origin("one", 54321).unwrap(),
                "http://opensandbox-worker:54321"
            );
            assert_eq!(
                routes.origin("two", 18790).unwrap(),
                "http://worker-2.sandbox.svc.cluster.local:18790"
            );
            assert_eq!(
                routes.origin("three", 18790).unwrap(),
                "http://127.0.0.2:18790"
            );
            assert!(routes.origin("other", 18790).is_err());
            for bad in [-1, 0, 65536] {
                assert!(routes.origin("one", bad).is_err());
            }
        }
    }

    #[test]
    fn invalid_routes_never_fall_back() {
        for raw in [
            "",
            "null",
            "[]",
            "{}",
            "not-json",
            r#"{"":"dns"}"#,
            r#"{"one":1}"#,
            r#"{"a":"opensandbox-worker","b":"unsafe/path"}"#,
            r#"{"n":"first","n":"second"}"#,
            r#"{"n":"first"} {}"#,
        ] {
            assert!(Routes::parse(Some(raw), false).is_err());
        }
        for invalid in [
            "",
            " ",
            "http://worker",
            "worker:9999",
            "worker/",
            "user@worker",
            "a.b#x",
            "worker?x",
            "a..b",
            "-host",
            "host-",
            "file_name",
            "[::1]",
            "127.1",
            "127.0.0.999",
            "0177.0.0.1",
            "0x7f000001",
            "127.0.0.1.",
        ] {
            assert!(!host(invalid), "{invalid}");
        }
    }
}
