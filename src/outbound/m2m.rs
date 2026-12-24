//! 每次出网按工作区密文重新换取短期令牌。数据库只保存引用，不在副本间同步令牌。
use crate::{
    model::*,
    store::{Store, run_root},
};
use serde::Deserialize;
use serde_json::{Value as V, json};
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use url::Url;

const PREFIX: &str = "${fc.sandbox.identity.oauth.m2m:";
const LIMIT: usize = 65536;
const CONTROL: &str = "@fc.sandbox.identity";
const OPTIONS: &str = "fc.sandbox.identity.oauth.m2m.options";

fn options(rules: &V) -> Result<serde_json::Map<String, V>> {
    let Some(rule) = rules.get(CONTROL) else {
        return Ok(Default::default());
    };
    let headers = &rule[0]["transform"]["headers"];
    // 这个伪目标不发往上游。只接受唯一的 M2M 控制头，避免忽略拼错的限制项。
    if rule.as_array().is_none_or(|a| a.len() != 1)
        || rule[0].as_object().is_none_or(|m| m.len() != 1)
        || rule[0]["transform"]
            .as_object()
            .is_none_or(|m| m.len() != 1)
        || headers.as_object().is_none_or(|m| m.len() != 1)
    {
        return Err(invalid());
    }
    serde_json::from_str(headers[OPTIONS].as_str().ok_or_else(invalid)?).map_err(|_| invalid())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Provider {
    token_url: String,
    client_id: String,
    client_secret: String,
    #[serde(default)]
    scopes: Vec<String>,
    audience: Option<String>,
    target: String,
}

fn invalid() -> Fault {
    Fault::bad("M2M 凭证或目标配置无效")
}
fn unavailable() -> Fault {
    Fault::new(502, "m2m_unavailable", "无法获取 M2M 访问令牌")
}

fn test_host(ns: &str) -> Option<String> {
    let suffix = ns.strip_prefix("opensandbox_test_")?;
    (suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("{}.opensandbox-id.test", ns.replace('_', "-")))
}

fn domain(s: &str) -> bool {
    s.contains('.')
        && s.len() <= 253
        && matches!(url::Host::parse(s),Ok(url::Host::Domain(d)) if d==s)
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

impl Provider {
    fn restrict(&mut self, setting: Option<&V>) -> Result<()> {
        let Some(setting) = setting else {
            return Ok(());
        };
        let fields = setting.as_object().ok_or_else(invalid)?;
        if fields.is_empty()
            || fields
                .keys()
                .any(|k| !matches!(k.as_str(), "scopes" | "customParameters"))
        {
            return Err(invalid());
        }
        if let Some(custom) = fields.get("customParameters") {
            let audience = custom["audience"].as_str().ok_or_else(invalid)?;
            if custom.as_object().is_none_or(|o| o.len() != 1)
                || self.audience.as_deref() != Some(audience)
            {
                return Err(invalid());
            }
        }
        if let Some(raw) = fields.get("scopes") {
            // 空 scope 可能使签发站回退到更宽的默认授权，必须显式选择非空子集。
            let scopes: Vec<String> = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
            if scopes.is_empty()
                || scopes.len() > self.scopes.len()
                || scopes
                    .iter()
                    .enumerate()
                    .any(|(i, s)| !self.scopes.contains(s) || scopes[..i].contains(s))
            {
                return Err(invalid());
            }
            self.scopes = scopes;
        }
        Ok(())
    }

    fn read(st: &Store, row: &V, target: &str) -> Result<Self> {
        // 未标记的历史密文可能仍被普通环境变量引用，不能用来签发令牌。
        if row["_m2m"] != true {
            return Err(Fault::denied());
        }
        let id = row["id"].as_str().ok_or_else(invalid)?;
        let cipher =
            hex::decode(row["_cipher"].as_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let raw = crate::pools::open(st, id, &cipher)?;
        let p: Self = serde_json::from_str(&raw).map_err(|_| invalid())?;
        let host = target.strip_suffix(":443").unwrap_or(target);
        if !domain(host)
            || p.target.strip_suffix(":443").unwrap_or(&p.target) != host
            || p.client_id.trim().is_empty()
            || p.client_secret.trim().is_empty()
            || p.scopes.iter().any(|s| {
                s.is_empty() || !s.bytes().all(|b| matches!(b,0x21|0x23..=0x5b|0x5d..=0x7e))
            })
            || p.audience.as_ref().is_some_and(|a| a.trim().is_empty())
        {
            return Err(invalid());
        }
        p.endpoint(&st.ns)?;
        Ok(p)
    }

    fn endpoint(&self, ns: &str) -> Result<Url> {
        let url = Url::parse(&self.token_url).map_err(|_| invalid())?;
        let host = url.domain().ok_or_else(invalid)?;
        // 测试空间只能使用固定的本地模拟签发站；正式空间不接受自定义信任根或非标准端口。
        if ns.starts_with("opensandbox_test_") {
            if self.token_url
                != format!("https://{}:22415/token", test_host(ns).ok_or_else(invalid)?)
            {
                return Err(invalid());
            }
        } else if url.scheme() != "https"
            || !domain(host)
            || host.ends_with(".test")
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !self.token_url.starts_with(&format!("https://{host}/"))
        {
            return Err(invalid());
        }
        Ok(url)
    }

    async fn token(&self, ns: &str) -> Result<String> {
        let url = self.endpoint(ns)?;
        let host = url.domain().ok_or_else(invalid)?;
        let mut client = reqwest::Client::builder()
            .https_only(true)
            .http1_only()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8));
        let pin = if test_host(ns).is_some() {
            let ca = std::fs::read(run_root().join("m2m-ca.pem")).map_err(|_| unavailable())?;
            client = client.tls_built_in_root_certs(false).add_root_certificate(
                reqwest::Certificate::from_pem(&ca).map_err(|_| unavailable())?,
            );
            SocketAddr::from((Ipv4Addr::LOCALHOST, 22415))
        } else {
            // 固定本次解析到的公网 IPv4，TLS 校验和 Host 仍使用配置中的域名。
            tokio::time::timeout(Duration::from_secs(3),tokio::net::lookup_host((host,443)))
                .await.map_err(|_|unavailable())?.map_err(|_|unavailable())?
                .find(|addr|matches!(addr,SocketAddr::V4(a) if super::proxy::public(*a.ip()) && !a.ip().is_loopback()))
                .ok_or_else(unavailable)?
        };
        let client = client
            .resolve(host, pin)
            .build()
            .map_err(|_| unavailable())?;
        let scope = self.scopes.join(" ");
        let mut form = vec![
            ("grant_type", "client_credentials"),
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.as_str()),
        ];
        if !scope.is_empty() {
            form.push(("scope", &scope));
        }
        if let Some(a) = &self.audience {
            form.push(("audience", a));
        }
        let mut response = client
            .post(url)
            .form(&form)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if response.status() != reqwest::StatusCode::OK
            || response.content_length().is_some_and(|n| n > LIMIT as u64)
            || !response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                })
        {
            return Err(unavailable());
        }
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await.map_err(|_| unavailable())? {
            if bytes.len() + part.len() > LIMIT {
                return Err(unavailable());
            }
            bytes.extend_from_slice(&part);
        }
        let body: V = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        let token = body["access_token"].as_str().ok_or_else(unavailable)?;
        if body.get("error").is_some()
            || !body["token_type"]
                .as_str()
                .is_some_and(|t| t.eq_ignore_ascii_case("bearer"))
            || body
                .get("expires_in")
                .is_some_and(|v| v.as_u64().unwrap_or_default() == 0)
            || !(1..=2041).contains(&token.len())
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
            || body
                .get("scope")
                .is_some_and(|v| v.as_str() != Some(scope.as_str()))
        {
            return Err(unavailable());
        }
        Ok(token.to_owned())
    }
}

fn placeholder(text: &str) -> Result<(&str, bool)> {
    let raw = text.strip_prefix("Bearer ").unwrap_or(text);
    let key = raw
        .strip_prefix(PREFIX)
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(invalid)?;
    if key.contains("--") {
        return Err(invalid());
    }
    Ok((name(key)?, raw != text))
}

pub async fn bind(st: &Store, team: &str, identity: Option<&str>, rules: &V) -> Result<V> {
    let mut refs = json!({});
    let settings = options(rules)?;
    let mut used = std::collections::HashSet::new();
    for (target, list) in rules.as_object().ok_or_else(invalid)? {
        if target == CONTROL || target == super::resign::RULE {
            continue;
        }
        let headers = list[0]["transform"]["headers"]
            .as_object()
            .ok_or_else(invalid)?;
        for (header, value) in headers {
            let text = value.as_str().ok_or_else(invalid)?;
            if !text.contains("${fc.sandbox.identity.oauth.m2m") {
                continue;
            }
            let (provider, _) = placeholder(text)?;
            let agent = name(identity.ok_or_else(Fault::denied)?)?;
            // 分隔符两侧必须唯一，禁止不同身份拼接出相同的密文名。
            if agent.contains("--")
                || agent.ends_with('-')
                || header.to_ascii_lowercase().starts_with("fc.sandbox.")
                || headers.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("fc.sandbox.network.tls-skip-verify") && v == "true"
                })
            {
                return Err(invalid());
            }
            let alias = format!("{agent}--{provider}");
            let row = st.item(team, "secret", name(&alias)?).await?;
            if row["name"] != alias {
                return Err(Fault::denied());
            }
            Provider::read(st, &row, target)?.restrict(settings.get(provider))?;
            used.insert(provider);
            refs[target][header] = row["id"].clone();
        }
    }
    if settings.keys().any(|k| !used.contains(k.as_str())) {
        return Err(invalid());
    }
    Ok(refs)
}

pub async fn materialize(st: &Store, team: &str, net: &mut V) -> Result<()> {
    let Some(refs) = net.get("_m2m") else {
        return Ok(());
    };
    let refs = refs.as_object().ok_or_else(Fault::denied)?;
    let settings = options(&net["rules"])?;
    // 只按绑定时的目标和头名替换，其他规则或已解密密钥中的同名字符串不参与匹配。
    let mut tokens = std::collections::HashMap::new();
    let mut updates = Vec::new();
    for (target, fields) in refs {
        for (header, id) in fields.as_object().ok_or_else(Fault::denied)? {
            let uid = id.as_str().ok_or_else(Fault::denied)?;
            let text = net["rules"][target][0]["transform"]["headers"][header]
                .as_str()
                .ok_or_else(Fault::denied)?;
            let (provider, bearer) = placeholder(text)?;
            let row = st.item(team, "secret", uid).await?;
            if row["id"] != uid
                || !row["name"]
                    .as_str()
                    .is_some_and(|n| n.ends_with(&format!("--{provider}")))
            {
                return Err(Fault::denied());
            }
            let mut p = Provider::read(st, &row, target)?;
            p.restrict(settings.get(provider))?;
            let token = match tokens.entry(uid) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(p.token(&st.ns).await?),
            };
            let value = if bearer {
                format!("Bearer {token}")
            } else {
                token.clone()
            };
            updates.push((target.clone(), header.clone(), value));
        }
    }
    for (target, header, value) in updates {
        net["rules"][target][0]["transform"]["headers"][header] = json!(value);
    }
    Ok(())
}
