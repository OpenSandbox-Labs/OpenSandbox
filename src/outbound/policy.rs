use hyper::{
    HeaderMap,
    header::{HeaderName, HeaderValue},
};
use ipnet::Ipv4Net;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashSet, net::Ipv4Addr};

// E2B 只保留 transform.headers，使用保留字段传递范围，转发前移除。
const GIT: &str = "fc.sandbox.network.git-repository";
const REPLACE: &str = "fc.sandbox.network.header-value-replacements";
const SKIP: &str = "fc.sandbox.network.tls-skip-verify";
const INVALID: &str = "出网凭证配置无效";
const LIMIT: &str = "出网凭证配置超出限制";

pub(super) fn dns(host: &str) -> bool {
    host.len() <= 253
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn target(key: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = match key.split_once(':') {
        Some((host, raw)) => {
            if !raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let p = raw.parse::<u16>().ok()?;
            if matches!(p, 0 | 53) {
                return None;
            }
            (host, Some(p))
        }
        None => (key, None),
    };
    (dns(host) || host.parse::<Ipv4Addr>().is_ok()).then_some((host, port))
}

fn protected(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "keep-alive"
            | "te"
            | "trailer"
            | "forwarded"
            | "via"
            | "expect"
            | "x-real-ip"
            | "x-original-url"
            | "x-rewrite-url"
    ) || ["proxy-", "x-envoy-", "x-forwarded-", "fc.sandbox."]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    placeholder: String,
    value: String,
}

#[derive(Default)]
struct Rule {
    skip: bool,
    fixed: HeaderMap,
    replacements: Vec<Replacement>,
}

// 解析错误统一映射为固定文案，避免 serde 的错误上下文把凭证带到响应或日志中。
fn parse_rule(raw: &Value) -> Result<Rule, String> {
    let [item] = raw.as_array().ok_or(INVALID)?.as_slice() else {
        return Err(INVALID.into());
    };
    let headers = item["transform"]["headers"].as_object().ok_or(INVALID)?;
    let git = headers.get(GIT);
    if let Some(path) = git {
        let repo = path
            .as_str()
            .and_then(|p| p.strip_prefix('/'))
            .ok_or(INVALID)?;
        if !repo.ends_with(".git")
            || repo.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
            || headers.len() != 2
            || !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("authorization"))
        {
            return Err(INVALID.into());
        }
    }
    if headers.is_empty()
        || item.as_object().is_none_or(|v| v.len() != 1)
        || item["transform"].as_object().is_none_or(|v| v.len() != 1)
    {
        return Err(INVALID.into());
    }
    let mut rule = Rule::default();
    let mut seen = HashSet::new();
    for (key, val) in headers {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| INVALID)?;
        if !seen.insert(name.clone()) {
            return Err(INVALID.into());
        }
        let text = val.as_str().ok_or(INVALID)?;
        match name.as_str() {
            GIT if key == GIT => continue,
            GIT => return Err(INVALID.into()),
            SKIP => rule.skip = text.parse::<bool>().map_err(|_| INVALID)?,
            REPLACE => {
                let list: Vec<Replacement> = serde_json::from_str(text).map_err(|_| INVALID)?;
                if !(1..=16).contains(&list.len()) {
                    return Err(LIMIT.into());
                }
                for (i, r) in list.iter().enumerate() {
                    let p = &r.placeholder;
                    if !(8..=128).contains(&p.len())
                        || !p
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                        || r.value.is_empty()
                        || r.value.len() > 2048
                        || p == &r.value
                        || HeaderValue::from_str(&r.value).is_err()
                        || list[..i]
                            .iter()
                            .any(|a| a.placeholder.contains(p) || p.contains(&a.placeholder))
                    {
                        return Err(INVALID.into());
                    }
                }
                rule.replacements = list;
            }
            n => {
                if protected(n) || n.len() > 64 || text.len() > 2048 || rule.fixed.len() >= 20 {
                    return Err(INVALID.into());
                }
                let mut value = HeaderValue::from_str(text).map_err(|_| INVALID)?;
                value.set_sensitive(true);
                rule.fixed.insert(name, value);
            }
        }
    }
    Ok(rule)
}

pub fn validate(net: &Value) -> Result<(), String> {
    for key in [super::meter::UP, super::meter::DOWN] {
        if net
            .get(key)
            .is_some_and(|v| !matches!(v.as_u64(), Some(0..=1_000_000_000)))
        {
            return Err("出网速率应为 0 至 1000000000 字节每秒".into());
        }
    }
    if !net.is_object()
        || net
            .get("allowInternetAccess")
            .is_some_and(|x| !x.is_boolean())
    {
        return Err("出网开关无效".into());
    }
    for key in ["allowOut", "denyOut"] {
        let Some(list) = net.get(key) else { continue };
        for entry in list.as_array().ok_or("出网清单须为数组")? {
            let s = entry.as_str().ok_or("出网目标须为字符串")?;
            let s = if s == "::/0" {
                s
            } else if let Some((host, port)) = s.split_once(':') {
                if !matches!(port.parse::<u16>(), Ok(1..=65535))
                    || port == "53"
                    || port.starts_with(['+', '0'])
                {
                    return Err("出网端口无效".into());
                }
                host
            } else {
                s
            };
            // 旧模板附带 IPv6 全拒绝项，实际代理只解析 IPv4。
            if !(key == "denyOut" && s == "::/0")
                && s.parse::<Ipv4Net>().is_err()
                && s.parse::<Ipv4Addr>().is_err()
                && !dns(s.strip_prefix("*.").unwrap_or(s))
            {
                return Err("出网目标须为 IPv4、CIDR、域名或通配子域名".into());
            }
        }
    }
    let Some(raw) = net.get("rules") else {
        return Ok(());
    };
    let rules = raw.as_object().ok_or(INVALID)?;
    if rules.len() > 10 || raw.to_string().len() > 65536 {
        return Err(LIMIT.into());
    }
    let mut seen = HashSet::new();
    let mut ports = HashSet::new();
    let mut count = 0;
    for (key, value) in rules {
        if key == super::resign::RULE {
            count += super::resign::validate(value)?;
            if count > 64 {
                return Err(LIMIT.into());
            }
            continue;
        }
        if key == "@fc.sandbox.identity" {
            continue;
        }
        let (host, port) = target(key).ok_or("凭证目标或端口无效")?;
        if !seen.insert((host.to_ascii_lowercase(), port)) {
            return Err("凭证目标重复".into());
        }
        if let Some(p) = port
            && !matches!(p, 80 | 443)
        {
            ports.insert(p);
        }
        if value[0]["transform"]["headers"].get(GIT).is_some() && port != Some(443) {
            return Err(INVALID.into());
        }
        count += parse_rule(value)?.replacements.len();
        if count > 64 || ports.len() > 5 {
            return Err(LIMIT.into());
        }
    }
    Ok(())
}

#[cfg(test)]
fn allowed(net: &Value, host: &str, ip: Ipv4Addr) -> bool {
    allowed_port(net, host, ip, 443)
}
pub fn allowed_port(net: &Value, host: &str, ip: Ipv4Addr, port: u16) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let matches = |s: &str| {
        let s = if let Some((host, p)) = s.split_once(':') {
            if p.parse::<u16>().ok() != Some(port) {
                return false;
            }
            host
        } else {
            s
        };
        if let Ok(addr) = s.parse::<Ipv4Addr>() {
            return addr == ip;
        }
        if let Ok(range) = s.parse::<Ipv4Net>() {
            return range.contains(&ip);
        }
        if let Some(suffix) = s.strip_prefix("*.") {
            return host
                .strip_suffix(&suffix.to_ascii_lowercase())
                .is_some_and(|prefix| prefix.len() > 1 && prefix.ends_with('.'));
        }
        host.eq_ignore_ascii_case(s)
    };
    let allow = net["allowOut"].as_array().map_or(&[][..], Vec::as_slice);
    let deny = net["denyOut"].as_array().map_or(&[][..], Vec::as_slice);
    // 显式允许覆盖拒绝。只配置允许清单时，未命中的地址默认拒绝。
    allow.iter().filter_map(Value::as_str).any(matches)
        || (net["allowInternetAccess"] == true
            && (allow.is_empty() || !deny.is_empty())
            && !deny.iter().filter_map(Value::as_str).any(matches))
}

fn selected<'a>(net: &'a Value, host: &str, port: u16) -> Option<&'a Value> {
    let mut fallback = None;
    for (key, value) in net["rules"].as_object()? {
        if key == super::resign::RULE || key == "@fc.sandbox.identity" {
            continue;
        }
        let (name, p) = target(key)?;
        if !name.eq_ignore_ascii_case(host.trim_end_matches('.')) {
            continue;
        }
        if p == Some(port) {
            return Some(value);
        }
        if p.is_none() && matches!(port, 80 | 443) {
            fallback = Some(value)
        }
    }
    fallback
}

#[cfg(test)]
fn has_rule(net: &Value, host: &str, port: u16) -> bool {
    selected(net, host, port).is_some()
}

pub fn transform(
    net: &Value,
    host: &str,
    port: u16,
    request: Option<(&hyper::Method, &str)>,
    headers: &mut HeaderMap,
) -> Result<bool, String> {
    headers.remove(GIT);
    headers.remove(REPLACE);
    headers.remove(SKIP);
    let Some(raw) = selected(net, host, port) else {
        return Ok(false);
    };
    let rule = parse_rule(raw)?;
    if let Some(repo) = raw[0]["transform"]["headers"][GIT].as_str() {
        // 仅向经过证书校验的 Git 读取端点注入凭据，原始路径逐字匹配，拒绝路径重写。
        let (method, path) = request.ok_or(INVALID)?;
        match (method.as_str(), path.strip_prefix(repo)) {
            ("GET", Some("/info/refs?service=git-upload-pack"))
            | ("POST", Some("/git-upload-pack")) => {}
            _ => return Err(INVALID.into()),
        }
        let mut safe = HeaderMap::new();
        for name in [
            "git-protocol",
            "user-agent",
            "content-type",
            "accept",
            "accept-encoding",
            "content-encoding",
        ] {
            if let Some(value) = headers.remove(name) {
                safe.insert(name, value);
            }
        }
        *headers = safe;
    }
    // 只扫描原始字节，避免凭证里出现另一个占位符时发生级联替换。
    if !rule.replacements.is_empty() {
        for (name, value) in headers.iter_mut() {
            if protected(name.as_str()) || rule.fixed.contains_key(name) {
                continue;
            }
            let mut rest = value.as_bytes();
            let mut out = Vec::new();
            while !rest.is_empty() {
                if let Some(r) = rule
                    .replacements
                    .iter()
                    .find(|r| rest.starts_with(r.placeholder.as_bytes()))
                {
                    out.extend_from_slice(r.value.as_bytes());
                    rest = &rest[r.placeholder.len()..];
                } else {
                    out.push(rest[0]);
                    rest = &rest[1..];
                }
                if out.len() > 65536 {
                    return Err("替换后的请求头过长".into());
                }
            }
            if out != value.as_bytes() {
                *value = HeaderValue::from_bytes(&out).map_err(|_| INVALID)?;
                value.set_sensitive(true);
            }
        }
    }
    for (name, value) in &rule.fixed {
        headers.insert(name.clone(), value.clone());
    }
    Ok(rule.skip)
}

// 限制为 /24 或更窄，每个地址都复用代理的保留网段判断，防止跨越特殊地址。
pub(crate) fn endpoint(entry: &str) -> Option<(Ipv4Net, u16)> {
    let (host, p) = entry.split_once(':')?;
    let port = p.parse::<u16>().ok()?;
    if matches!(port, 0 | 53) {
        return None;
    }
    let range = host
        .parse::<Ipv4Net>()
        .ok()
        .or_else(|| host.parse::<Ipv4Addr>().ok().map(Ipv4Net::from))?;
    if range.prefix_len() < 24
        || range.addr() != range.network()
        || !(u32::from(range.network())..=u32::from(range.broadcast()))
            .all(|ip| super::public_ipv4(ip.into()))
    {
        return None;
    }
    Some((range, port))
}
pub(super) fn transparent(raw: &Value) -> Result<(), &'static str> {
    const INVALID: &str = "透明网络仅支持最多 64 个公网 IPv4 目标";
    let public = super::public_ipv4;
    let mut count = 0;
    for (protocol, targets) in raw.as_object().ok_or(INVALID)? {
        match protocol.as_str() {
            "tcp" | "udp" => {
                for entry in targets.as_array().ok_or(INVALID)? {
                    endpoint(entry.as_str().ok_or(INVALID)?).ok_or(INVALID)?;
                    count += 1;
                }
            }
            "proxy" if targets.is_boolean() => (),
            "uploadBytesPerSecond" | "downloadBytesPerSecond"
                if matches!(targets.as_u64(), Some(0..=1_000_000_000)) =>
            {
                ()
            }
            "maxConnections" | "newConnectionsPerSecond"
                if matches!(targets.as_u64(), Some(0..=65535)) =>
            {
                ()
            }
            "dnsZones" if raw.get("dns").is_some() => {
                let zones = targets.as_array().ok_or(INVALID)?;
                if !(1..=32).contains(&zones.len())
                    || !zones.iter().all(|v| v.as_str().is_some_and(dns))
                {
                    return Err("dnsZones 需要 1 到 32 个域名");
                }
            }
            "dns" => {
                if !targets
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .is_some_and(public)
                {
                    return Err(INVALID);
                }
                count += 1;
            }
            _ => return Err(INVALID),
        }
    }
    if count > 64 || (count == 0 && raw.get("tcp").is_none() && raw.get("udp").is_none()) {
        return Err(INVALID);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proxy_ports_and_native_cidrs() {
        let net = json!({"allowOut":["*.example.org:443","8.8.8.0/24:80"]});
        validate(&net).unwrap();
        let ip = Ipv4Addr::new(8, 8, 8, 8);
        assert!(allowed_port(&net, "a.example.org", ip, 443));
        assert!(!allowed_port(&net, "example.org", ip, 443));
        assert!(allowed_port(&net, "example.org", ip, 80));
        assert!(!allowed_port(&net, "a.example.org", ip, 8443));
        assert!(endpoint("1.1.1.0/24:443").is_some());
        for bad in [
            "1.1.1.1/24:443",
            "1.1.0.0/16:443",
            "168.63.129.0/24:443",
            "1.1.1.1:53",
        ] {
            assert!(endpoint(bad).is_none());
        }
    }

    #[test]
    fn transparent_public_targets_only() {
        assert!(transparent(&json!({"tcp":["1.1.1.1:443"],"dns":"8.8.8.8"})).is_ok());
        for raw in [
            json!({}),
            json!({"tcp":["127.0.0.1:443"]}),
            json!({"udp":["1.1.1.1:53"]}),
            json!({"dns":"169.254.169.254"}),
            json!({"tcp":["example.org:443"]}),
            json!({"udp":vec!["1.1.1.1:123";65]}),
        ] {
            assert!(transparent(&raw).is_err());
        }
    }

    #[test]
    fn allow_list_precedes_deny_and_denies_unlisted_hosts() {
        let ip = Ipv4Addr::new(8, 8, 8, 8);
        let mut net = json!({"allowInternetAccess":true,"allowOut":["*.example.com"]});
        assert!(!allowed(&json!({}), "example.com", ip));
        assert!(allowed(&net, "a.b.EXAMPLE.com", ip));
        assert!(!allowed(&net, "badexample.com", ip));
        assert!(!allowed(&net, "example.com", ip));
        net["denyOut"] = json!(["8.8.8.0/24"]);
        assert!(allowed(&net, "a.example.com", ip));
        assert!(!allowed(&net, "other.org", ip));
        assert!(allowed(&net, "other.org", Ipv4Addr::new(1, 1, 1, 1)));
        net["allowOut"] = json!(["8.8.8.8"]);
        net["allowInternetAccess"] = json!(false);
        assert!(allowed(&net, "other.org", ip));
    }

    #[test]
    fn explicit_port_never_inherits_credentials_or_tls_flags() {
        let net = json!({"rules":{
            "api.test":[{"transform":{"headers":{"Authorization":"fixed",(SKIP):"true"}}}],
            "API.test:443":[{"transform":{"headers":{"x-api":"specific"}}}],
            "8.8.8.8:8443":[{"transform":{"headers":{"x-api":"ip"}}}]
        }});
        validate(&net).unwrap();
        let mut h = HeaderMap::new();
        h.insert(SKIP, "true".parse().unwrap());
        assert!(!transform(&net, "api.test", 443, None, &mut h).unwrap());
        assert_eq!(h["x-api"], "specific");
        assert!(!h.contains_key("authorization") && !h.contains_key(SKIP));
        assert!(transform(&net, "api.test", 80, None, &mut h).unwrap());
        assert_eq!(h["authorization"], "fixed");
        assert!(!has_rule(&net, "x.api.test", 80));
        assert!(!has_rule(&net, "api.test", 8443));
        assert!(has_rule(&net, "8.8.8.8", 8443));
        assert!(!allowed(&net, "api.test", Ipv4Addr::new(8, 8, 8, 8)));
    }

    #[test]
    fn single_pass_respects_protected_headers_and_fixed_override() {
        let replacements = json!([{"placeholder":"TOKEN_01","value":"TOKEN_02"},{"placeholder":"TOKEN_02","value":"secret"}]);
        let net = json!({"rules":{"api.test":[{"transform":{"headers":{(REPLACE):replacements.to_string(),"Authorization":"fixed"}}}]}});
        validate(&net).unwrap();
        let mut h = HeaderMap::new();
        for name in [
            "host",
            "x-forwarded-host",
            "authorization",
            "x-token",
            REPLACE,
        ] {
            h.insert(name, "TOKEN_01 TOKEN_01 TOKEN_02".parse().unwrap());
        }
        assert!(!transform(&net, "api.test", 443, None, &mut h).unwrap());
        assert_eq!(h["x-token"], "TOKEN_02 TOKEN_02 secret");
        assert!(h["x-token"].is_sensitive());
        assert_eq!(h["authorization"], "fixed");
        assert_eq!(h["host"], "TOKEN_01 TOKEN_01 TOKEN_02");
        assert_eq!(h["x-forwarded-host"], h["host"]);
        assert!(!h.contains_key(REPLACE));
    }

    #[test]
    fn git_repository_only_authorizes_smart_http_reads() {
        use hyper::Method;
        let net = json!({"rules":{"git.test:443":[{"transform":{"headers":{(GIT):"/org/r.git","Authorization":"Basic fixed"}}}]}});
        validate(&net).unwrap();
        let refs = "/org/r.git/info/refs?service=git-upload-pack";
        for (method, path) in [
            (Method::GET, refs),
            (Method::POST, "/org/r.git/git-upload-pack"),
        ] {
            let mut h = HeaderMap::new();
            h.insert("git-protocol", "version=2".parse().unwrap());
            h.insert("x-original-url", "/other".parse().unwrap());
            assert!(!transform(&net, "git.test", 443, Some((&method, path)), &mut h).unwrap());
            assert_eq!(h["authorization"], "Basic fixed");
            assert_eq!(h["git-protocol"], "version=2");
            assert!(!h.contains_key("x-original-url"));
            assert!(!h.contains_key(GIT));
        }
        for request in [
            None,
            Some((&Method::POST, refs)),
            Some((&Method::GET, "/org/s.git/info/refs?service=git-upload-pack")),
            Some((&Method::POST, "/org/r.git/git-receive-pack")),
            Some((&Method::POST, "/org/r.git/../s.git/git-upload-pack")),
            Some((&Method::POST, "/org/r.git/git-upload-pack?extra")),
        ] {
            let mut h = HeaderMap::new();
            assert!(transform(&net, "git.test", 443, request, &mut h).is_err());
            assert!(h.is_empty());
        }
        for path in ["/org/../r.git", "/org/%2f.git", "/org/r", ""] {
            let mut bad = net.clone();
            bad["rules"]["git.test:443"][0]["transform"]["headers"][GIT] = json!(path);
            assert!(validate(&bad).is_err());
        }
    }

    #[test]
    fn invalid_configuration_never_echoes_secrets() {
        for key in [
            "*.test",
            "::1",
            "a:53",
            "a:0",
            "a:65536",
            "a:+80",
            "https://a",
            "a/path",
            "8.8.8.0/24",
        ] {
            assert!(
                validate(
                    &json!({"rules":{(key):[{"transform":{"headers":{"x-token":"secret"}}}]}})
                )
                .is_err()
            );
        }
        for headers in [
            json!({"Host":"secret"}),
            json!({"X-Envoy-foo":"secret"}),
            json!({"x":"secret\r\n"}),
            json!({"x":"secret","X":"b"}),
            json!({(SKIP):true}),
            json!({(SKIP):"True"}),
            json!({(REPLACE):"secret"}),
            json!({(REPLACE):json!([{"placeholder":"TOKEN_01","value":"secret"},{"placeholder":"TOKEN_012","value":"b"}]).to_string()}),
        ] {
            let err = validate(&json!({"rules":{"api.test":[{"transform":{"headers":headers}}]}}))
                .unwrap_err();
            assert!(!err.contains("secret"));
        }
    }
}
