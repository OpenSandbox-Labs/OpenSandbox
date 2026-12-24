//! 自带凭据只在可信出网代理解密。拒绝时不传播解析器、URL 或签名库的错误文本。
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper::{HeaderMap, Method, header::HeaderValue};
use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use url::Url;

pub(super) const RULE: &str = "fc.sandbox.network.resign-credentials";
const REPLACE: &str = "fc.sandbox.network.header-value-replacements";
const TOKEN: &str = "x-acs-security-token";
const ALG: &str = "ACS3-HMAC-SHA256";
type Pairs = BTreeMap<String, String>;
type Check<T> = Result<T, ()>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    placeholder: String,
    value: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Credential {
    access_key_id: String,
    access_key_secret: String,
    security_token: Option<String>,
    domains: Option<Vec<String>>,
}
fn identifier(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn credentials(raw: &Value) -> Check<BTreeMap<String, Credential>> {
    let headers = &raw[0]["transform"]["headers"];
    if raw.as_array().ok_or(())?.len() != 1
        || raw[0].as_object().ok_or(())?.len() != 1
        || raw[0]["transform"].as_object().ok_or(())?.len() != 1
        || headers.as_object().ok_or(())?.len() != 1
    {
        return Err(());
    }
    let entries: Vec<Mapping> =
        serde_json::from_str(headers[REPLACE].as_str().ok_or(())?).map_err(|_| ())?;
    if !(1..=64).contains(&entries.len()) {
        return Err(());
    }
    let mut out = BTreeMap::new();
    for entry in entries {
        let c: Credential = serde_json::from_str(&entry.value).map_err(|_| ())?;
        if !identifier(&entry.placeholder)
            || !identifier(&c.access_key_id)
            || entry.placeholder == c.access_key_id
            || std::iter::once(&c.access_key_secret)
                .chain(c.security_token.iter())
                .any(|v| v.is_empty() || !v.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(());
        }
        for domain in c.domains.iter().flatten() {
            let name = domain
                .strip_prefix("*.")
                .or_else(|| domain.strip_prefix('!'))
                .unwrap_or(domain);
            if !super::policy::dns(name) || !name.contains('.') {
                return Err(());
            }
        }
        if out.insert(entry.placeholder, c).is_some() {
            return Err(());
        }
    }
    Ok(out)
}
pub(super) fn validate(raw: &Value) -> Result<usize, String> {
    credentials(raw)
        .map(|v| v.len())
        .map_err(|_| "自带凭证重签配置无效".into())
}
fn matches_domain(host: &str, pattern: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix("*.") {
        host.strip_suffix(&suffix.to_ascii_lowercase())
            .is_some_and(|p| p.len() > 1 && p.ends_with('.'))
    } else {
        host.eq_ignore_ascii_case(pattern)
    }
}
impl Credential {
    fn permits(&self, host: &str) -> bool {
        let Some(list) = &self.domains else {
            return matches_domain(host, "*.aliyuncs.com");
        };
        !list.iter().any(|p| {
            p.strip_prefix('!')
                .is_some_and(|n| host.eq_ignore_ascii_case(n))
        }) && list.iter().any(|p| matches_domain(host, p))
    }
}

fn mac(md: MessageDigest, key: &str, input: &str) -> Check<Vec<u8>> {
    let key = PKey::hmac(key.as_bytes()).map_err(|_| ())?;
    let mut signer = Signer::new(md, &key).map_err(|_| ())?;
    signer.sign_oneshot_to_vec(input.as_bytes()).map_err(|_| ())
}
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}
fn parse(raw: &[u8]) -> Check<Pairs> {
    for (i, b) in raw.iter().enumerate() {
        if *b == b'%'
            && !raw
                .get(i + 1..i + 3)
                .is_some_and(|v| v.iter().all(u8::is_ascii_hexdigit))
        {
            return Err(());
        }
    }
    let mut pairs = Pairs::new();
    for (key, val) in url::form_urlencoded::parse(raw) {
        if key.is_empty()
            || key.contains('�')
            || val.contains('�')
            || pairs.insert(key.into_owned(), val.into_owned()).is_some()
        {
            return Err(());
        }
    }
    Ok(pairs)
}
fn canonical(pairs: &Pairs) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}
fn set(h: &mut HeaderMap, name: &'static str, value: &str) -> Check<()> {
    let mut val = HeaderValue::from_str(value).map_err(|_| ())?;
    val.set_sensitive(true);
    h.insert(name, val);
    Ok(())
}
fn field<'a>(h: &'a HeaderMap, name: &str) -> Check<&'a str> {
    let mut all = h.get_all(name).iter();
    let value = all.next().ok_or(())?.to_str().map_err(|_| ())?.trim();
    if all.next().is_some() || value.is_empty() {
        return Err(());
    }
    Ok(value)
}
fn valid_sha1(sig: &str) -> bool {
    STANDARD.decode(sig).is_ok_and(|d| d.len() == 20)
}
fn rpc(
    c: &Credential,
    url: &mut Url,
    method: &Method,
    h: &HeaderMap,
    body: &[u8],
    mut q: Pairs,
) -> Check<()> {
    if url.path() != "/"
        || !matches!(*method, Method::GET | Method::POST)
        || !q.remove("Signature").is_some_and(|s| valid_sha1(&s))
        || q.get("SignatureMethod").map(String::as_str) != Some("HMAC-SHA1")
        || q.get("SignatureVersion").map(String::as_str) != Some("1.0")
        || q.contains_key("SecurityToken") != c.security_token.is_some()
        || q.get("SecurityToken").is_some_and(String::is_empty)
        || !q
            .get("Timestamp")
            .is_some_and(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
        || ["SignatureNonce", "Timestamp", "Action", "Version"]
            .iter()
            .any(|k| q.get(*k).is_none_or(String::is_empty))
        || h.contains_key(TOKEN)
    {
        return Err(());
    }
    q.insert("AccessKeyId".into(), c.access_key_id.clone());
    q.remove("SecurityToken");
    if let Some(t) = &c.security_token {
        q.insert("SecurityToken".into(), t.clone());
    }
    let mut signed = q.clone();
    if !body.is_empty() {
        if method != Method::POST
            || field(h, "content-type")?.split(';').next()
                != Some("application/x-www-form-urlencoded")
        {
            return Err(());
        }
        for (k, v) in parse(body)? {
            if matches!(k.as_str(), "Signature" | "SecurityToken") || signed.insert(k, v).is_some()
            {
                return Err(());
            }
        }
    }
    let input = format!("{method}&%2F&{}", encode(&canonical(&signed)));
    let sig = mac(
        MessageDigest::sha1(),
        &format!("{}&", c.access_key_secret),
        &input,
    )?;
    q.insert("Signature".into(), STANDARD.encode(sig));
    url.set_query(Some(&canonical(&q)));
    Ok(())
}

fn acs3(
    c: &Credential,
    url: &Url,
    method: &Method,
    h: &HeaderMap,
    body: &[u8],
    query: &Pairs,
    signed: &str,
) -> Check<String> {
    let hash = hex::encode(Sha256::digest(body));
    if field(h, "x-acs-content-sha256")? != hash {
        return Err(());
    }
    chrono::DateTime::parse_from_rfc3339(field(h, "x-acs-date")?).map_err(|_| ())?;
    let mut names = vec!["host"];
    for key in h.keys() {
        let name = key.as_str();
        if name.starts_with("x-acs-") || matches!(name, "content-type" | "content-md5") {
            names.push(name)
        }
    }
    names.sort_unstable();
    for name in [
        "x-acs-date",
        "x-acs-signature-nonce",
        "x-acs-version",
        "x-acs-action",
    ] {
        field(h, name)?;
    }
    let list = names.join(";");
    if signed != list {
        return Err(());
    }
    let mut lines = String::new();
    for key in names {
        let value = if key == "host" {
            url.host_str().ok_or(())?
        } else {
            field(h, key)?
        };
        lines.push_str(&format!("{key}:{value}\n"));
    }
    let request = format!(
        "{method}\n{}\n{}\n{lines}\n{list}\n{hash}",
        url.path(),
        canonical(query)
    );
    let input = format!("{ALG}\n{}", hex::encode(Sha256::digest(request)));
    let sig = mac(MessageDigest::sha256(), &c.access_key_secret, &input)?;
    Ok(format!(
        "{ALG} Credential={},SignedHeaders={list},Signature={}",
        c.access_key_id,
        hex::encode(sig)
    ))
}
fn roa(c: &Credential, url: &Url, method: &Method, h: &mut HeaderMap, q: &Pairs) -> Check<String> {
    if field(h, "x-acs-signature-method")? != "HMAC-SHA1"
        || field(h, "x-acs-signature-version")? != "1.0"
    {
        return Err(());
    }
    for key in ["date", "x-acs-signature-nonce", "x-acs-version"] {
        field(h, key)?;
    }
    chrono::DateTime::parse_from_rfc2822(field(h, "date")?).map_err(|_| ())?;
    // reqwest 会补默认 Accept，必须和签名使用相同的值。
    if !h.contains_key("accept") {
        h.insert("accept", HeaderValue::from_static("*/*"));
    }
    let mut input = format!("{method}\n");
    for key in ["accept", "content-md5", "content-type", "date"] {
        if h.contains_key(key) {
            input.push_str(field(h, key)?)
        }
        input.push('\n');
    }
    let mut names: Vec<_> = h
        .keys()
        .map(|k| k.as_str())
        .filter(|k| k.starts_with("x-acs-"))
        .collect();
    names.sort_unstable();
    for key in names {
        input.push_str(&format!("{key}:{}\n", field(h, key)?));
    }
    input.push_str(url.path());
    if !q.is_empty() {
        input.push('?');
        input.push_str(&canonical(q));
    }
    let sig = mac(MessageDigest::sha1(), &c.access_key_secret, &input)?;
    Ok(format!("acs {}:{}", c.access_key_id, STANDARD.encode(sig)))
}

// 代理已核对 CONNECT、SNI 与 Host。只接受上游证书校验开启的 HTTPS 默认端口。
pub(super) fn apply(
    net: &Value,
    url: &mut Url,
    method: &Method,
    h: &mut HeaderMap,
    body: &[u8],
    verified: bool,
) -> Check<()> {
    let Some(raw) = net["rules"].get(RULE) else {
        return Ok(());
    };
    let auth = if h.contains_key("authorization") {
        field(h, "authorization")?.to_owned()
    } else {
        String::new()
    };
    let is_acs = auth.starts_with("ACS3");
    let is_roa = auth.starts_with("acs ");
    if !is_acs && !is_roa && !url.query_pairs().any(|(k, _)| k == "AccessKeyId") {
        return Ok(());
    }
    let q = parse(url.query().unwrap_or_default().as_bytes())?;
    let host = url.host_str().ok_or(())?;
    if !verified
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !super::policy::dns(host)
    {
        return Err(());
    }
    let entries = credentials(raw)?;
    let select = |id: &str| entries.get(id).filter(|c| c.permits(host)).ok_or(());
    if let Some(id) = q.get("AccessKeyId") {
        if !auth.is_empty() {
            return Err(());
        }
        let c = select(id)?;
        return rpc(c, url, method, h, body, q);
    }
    if q.contains_key("SecurityToken") || q.contains_key("Signature") {
        return Err(());
    }
    let (id, signed) = if is_acs {
        let (id, rest) = auth
            .strip_prefix("ACS3-HMAC-SHA256 Credential=")
            .ok_or(())?
            .split_once(",SignedHeaders=")
            .ok_or(())?;
        let (names, sig) = rest.split_once(",Signature=").ok_or(())?;
        if sig.len() != 64 || !sig.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(());
        }
        (id, Some(names))
    } else {
        let (id, sig) = auth
            .strip_prefix("acs ")
            .ok_or(())?
            .split_once(':')
            .ok_or(())?;
        if !valid_sha1(sig) {
            return Err(());
        }
        (id, None)
    };
    let c = select(id)?;
    // STS 请求必须携带占位 token；不允许把来路不明的 token 与长期密钥组合。
    match (&c.security_token, h.contains_key(TOKEN)) {
        (Some(t), true) => {
            field(h, TOKEN)?;
            set(h, TOKEN, t)?;
        }
        (None, false) => {}
        _ => return Err(()),
    }
    let value = if let Some(names) = signed {
        acs3(c, url, method, h, body, &q, names)?
    } else {
        roa(c, url, method, h, &q)?
    };
    set(h, "authorization", &value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const NAMES: &str = "host;x-acs-action;x-acs-content-sha256;x-acs-date;x-acs-security-token;x-acs-signature-nonce;x-acs-version";
    fn policy(domains: Value) -> Value {
        let value = json!({"accessKeyId":"demo-id","accessKeySecret":"fictional-secret","securityToken":"dummy-token","domains":domains});
        let entries = json!([{"placeholder":"alias","value":value.to_string()}]);
        json!({"rules":{(RULE):[{"transform":{"headers":{(REPLACE):entries.to_string()}}}]}})
    }
    fn net() -> Value {
        policy(json!(["*.example.test", "!blocked.example.test"]))
    }
    fn common() -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("x-acs-signature-nonce", "abc"),
            ("x-acs-version", "2026-01-01"),
            (TOKEN, "placeholder-token"),
        ] {
            set(&mut h, k, v).unwrap()
        }
        h
    }
    fn v3() -> HeaderMap {
        let mut h = common();
        set(
            &mut h,
            "authorization",
            &format!(
                "{ALG} Credential=alias,SignedHeaders={NAMES},Signature={}",
                "0".repeat(64)
            ),
        )
        .unwrap();
        set(&mut h, "x-acs-action", "Demo").unwrap();
        set(&mut h, "x-acs-date", "2026-01-01T00:00:00Z").unwrap();
        set(
            &mut h,
            "x-acs-content-sha256",
            &hex::encode(Sha256::digest(b"hello")),
        )
        .unwrap();
        h
    }
    // 期望值由独立的 Node crypto 对固定规范串计算。测试不创建任何网络连接。
    #[test]
    fn acs3_vector() {
        let mut h = v3();
        let mut url = Url::parse("https://api.example.test/demo?z=1&a=hello%20world").unwrap();
        apply(&net(), &mut url, &Method::POST, &mut h, b"hello", true).unwrap();
        assert!(h[TOKEN] == "dummy-token" && h[TOKEN].is_sensitive());
        assert!(
            h["authorization"]
                == format!(
                    "{ALG} Credential=demo-id,SignedHeaders={NAMES},Signature=28f23dcaf9bd092363819215acf4a5878485bb603701b4aa744f2183a0e059d3"
                )
        );
    }
    #[test]
    fn roa_vector() {
        let mut h = common();
        for (k, v) in [
            ("authorization", "acs alias:AAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            ("date", "Thu, 01 Jan 2026 00:00:00 GMT"),
            ("x-acs-signature-method", "HMAC-SHA1"),
            ("x-acs-signature-version", "1.0"),
        ] {
            set(&mut h, k, v).unwrap()
        }
        let mut url = Url::parse("https://api.example.test/demo?z=1&a=2").unwrap();
        apply(&net(), &mut url, &Method::GET, &mut h, b"", true).unwrap();
        assert!(h["authorization"] == "acs demo-id:hiZxiElUKQgd1RepRvvr8Fkjl5o=");
    }
    #[test]
    fn rpc_form_vector() {
        let mut h = HeaderMap::new();
        set(&mut h, "content-type", "application/x-www-form-urlencoded").unwrap();
        let mut url=Url::parse("https://api.example.test/?AccessKeyId=alias&Action=Demo&SecurityToken=placeholder-token&SignatureMethod=HMAC-SHA1&SignatureNonce=abc&SignatureVersion=1.0&Timestamp=2026-01-01T00%3A00%3A00Z&Version=2026-01-01&Signature=AAAAAAAAAAAAAAAAAAAAAAAAAAA%3D").unwrap();
        let mut bad = url.clone();
        assert!(
            apply(
                &net(),
                &mut bad,
                &Method::POST,
                &mut h,
                b"Action=conflict",
                true
            )
            .is_err()
        );
        apply(&net(), &mut url, &Method::POST, &mut h, b"Name=a+b", true).unwrap();
        let q = parse(url.query().unwrap().as_bytes()).unwrap();
        assert!(
            q["Signature"] == "BSHR6oWdyYIWv/wZyTRdzbEpx/w="
                && q["AccessKeyId"] == "demo-id"
                && q["SecurityToken"] == "dummy-token"
                && !q.contains_key("Name")
        );
    }
    #[test]
    fn reject_ambiguous_or_unverified_requests() {
        for raw in [
            "https://example.test/",
            "https://blocked.example.test/",
            "https://api.example.test.attacker.test/",
            "https://api.example.test:8443/",
            "http://api.example.test/",
            "https://api.example.test/?x=1&x=2",
            "https://api.example.test/?k=%xx",
        ] {
            assert!(
                apply(
                    &net(),
                    &mut Url::parse(raw).unwrap(),
                    &Method::POST,
                    &mut v3(),
                    b"hello",
                    true
                )
                .is_err()
            );
        }
        let mut url = Url::parse("https://api.example.test/").unwrap();
        assert!(apply(&net(), &mut url, &Method::POST, &mut v3(), b"hello", false).is_err());
        assert!(apply(&net(), &mut url, &Method::POST, &mut v3(), b"wrong", true).is_err());
        for domains in [Value::Null, json!([]), json!(["!api.example.test"])] {
            assert!(
                apply(
                    &policy(domains),
                    &mut url,
                    &Method::POST,
                    &mut v3(),
                    b"hello",
                    true
                )
                .is_err()
            );
        }
        for domain in [
            "*",
            "!*.example.test",
            "127.0.0.1",
            "bad:443",
            "bad.example.test/",
        ] {
            assert!(validate(&policy(json!([domain]))["rules"][RULE]).is_err());
        }
        let mut h = v3();
        h.append("authorization", HeaderValue::from_static("invalid"));
        assert!(apply(&net(), &mut url, &Method::POST, &mut h, b"hello", true).is_err());
    }
}
