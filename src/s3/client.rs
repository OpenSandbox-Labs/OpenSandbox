//! 运维配置是 S3 唯一信任根。只连接本机指定端口，租户不能传入端点、请求头或签名密钥。
use super::*;
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::{Method, Response};
use sha2::Sha256;
use std::{
    collections::HashMap,
    fs::File,
    io::ErrorKind,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    port: u16,
    region: String,
    teams: HashMap<String, Credentials>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Credentials {
    bucket: String,
    prefix: String,
    access: Access,
    access_key: String,
    secret_key: String,
}
pub struct Source {
    port: u16,
    region: String,
    auth: Credentials,
}

fn unavailable() -> Fault {
    Fault::new(503, "s3_source", "对象存储配置不可用，请联系管理员")
}
fn upstream() -> Fault {
    Fault::new(
        502,
        "s3_upstream",
        "对象存储请求未确认，请先核对对象和服务状态",
    )
}
pub fn size_error() -> Fault {
    Fault::new(413, "s3_size", "单个对象不能超过 1 MiB")
}

// 只允许相对对象名。明确拒绝歧义编码、父级段、控制字符和反斜杠，绝不对客户路径做二次解码。
pub fn valid_key(key: &str) -> bool {
    key.len() <= 1024
        && !key.contains(['%', '\\'])
        && !key.chars().any(char::is_control)
        && key.split('/').all(|p| !matches!(p, "" | "." | ".."))
}
pub fn valid_prefix(prefix: &str) -> bool {
    prefix.len() <= 512 && prefix.strip_suffix('/').is_some_and(valid_key)
}

pub fn source(team: &str) -> Result<Option<Source>> {
    let path = run_root().join("s3.json");
    let f = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|_| unavailable())?,
    };
    let meta = f.metadata().map_err(|_| unavailable())?;
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(unavailable());
    }
    let mut config: Settings = serde_json::from_reader(f).map_err(|_| unavailable())?;
    let Some(auth) = config.teams.remove(team) else {
        return Ok(None);
    };
    // 同一桶的工作区根必须互斥。配置错误时拒绝访问，不能靠名称约定隔离租户。
    if config.port < 1024
        || !safe_id(&config.region)
        || !valid_prefix(&auth.prefix)
        || !(3..=63).contains(&auth.bucket.len())
        || !auth
            .bucket
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'.'))
        || !safe_id(&auth.access_key)
        || auth.secret_key.len() < 8
        || config.teams.values().any(|a| {
            a.bucket == auth.bucket
                && (auth.prefix.starts_with(&a.prefix) || a.prefix.starts_with(&auth.prefix))
        })
    {
        return Err(unavailable());
    }
    Ok(Some(Source {
        port: config.port,
        region: config.region,
        auth,
    }))
}

pub(crate) fn encode(raw: &str, path: bool) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (path && b == b'/') {
            s.push(b as char)
        } else {
            write!(&mut s, "%{b:02X}").unwrap()
        }
    }
    s
}
fn mac(key: &[u8], msg: &str) -> Vec<u8> {
    let mut h = Hmac::<Sha256>::new_from_slice(key).unwrap();
    h.update(msg.as_bytes());
    h.finalize().into_bytes().to_vec()
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Objects {
    #[serde(default)]
    contents: Vec<Object>,
    is_truncated: bool,
    next_continuation_token: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Object {
    key: String,
    size: u64,
    last_modified: String,
    #[serde(rename = "ETag")]
    etag: String,
}

// 系统制品和租户文件共用签名算法，凭据与可访问的桶各自独立。
pub(crate) struct Signer<'a> {
    pub region: &'a str,
    pub access: &'a str,
    pub secret: &'a str,
}
impl Signer<'_> {
    // 普通请求和预签名分片共用 SigV4 密钥派生，仅规范请求不同。
    pub(crate) fn signature(&self, timestamp: &str, request: &str) -> String {
        let day = &timestamp[..8];
        let region = self.region;
        let secret = self.secret;
        let scope = format!("{day}/{region}/s3/aws4_request");
        let message = format!(
            "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
            digest(request)
        );
        let date_key = mac(format!("AWS4{}", secret).as_bytes(), day);
        let region_key = mac(&date_key, region);
        let signing_key = mac(&mac(&region_key, "s3"), "aws4_request");
        hex::encode(mac(&signing_key, &message))
    }

    pub fn authorization(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        headers: &std::collections::BTreeMap<&str, &str>,
    ) -> String {
        let Self { region, access, .. } = *self;
        let timestamp = headers["x-amz-date"];
        let payload = headers["x-amz-content-sha256"];
        let day = &timestamp[..8];
        let scope = format!("{day}/{region}/s3/aws4_request");
        let names = headers.keys().copied().collect::<Vec<_>>().join(";");
        let canonical: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
        let request = format!("{method}\n{path}\n{query}\n{canonical}\n{names}\n{payload}");
        let signature = self.signature(timestamp, &request);
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
            access
        )
    }
}

impl Source {
    pub fn view(&self) -> V {
        json!({"bucket":self.auth.bucket,"prefix":self.auth.prefix,"access":self.auth.access})
    }
    pub fn identity(&self) -> String {
        // 改端点、根目录、授权模式或上游身份都不能让历史授权意外指向新数据。
        digest(json!([self.port, self.region, self.view(), self.auth.access_key]).to_string())
    }
    pub(super) fn allows(&self, bucket: &str, prefix: &str, access: Access) -> bool {
        bucket == self.auth.bucket
            && prefix.starts_with(&self.auth.prefix)
            && valid_prefix(prefix)
            && self.auth.access.allows(access)
    }

    async fn send(
        &self,
        st: &Store,
        key: &str,
        query: &str,
        body: Option<Vec<u8>>,
        etag: Option<&str>,
    ) -> Result<Response> {
        let method = if body.is_some() {
            Method::PUT
        } else {
            Method::GET
        };
        let host = format!("127.0.0.1:{}", self.port);
        let path = format!("/{}/{}", self.auth.bucket, encode(key, true));
        let payload = digest(body.as_deref().unwrap_or_default());
        let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let signer = Signer {
            region: &self.region,
            access: &self.auth.access_key,
            secret: &self.auth.secret_key,
        };
        let mut headers = std::collections::BTreeMap::from([
            ("host", host.as_str()),
            ("x-amz-content-sha256", payload.as_str()),
            ("x-amz-date", timestamp.as_str()),
        ]);
        // 导出仅允许新建。列表发起的导入绑定所选版本，避免同名对象在选择后被替换。
        if body.is_some() {
            headers.insert("if-none-match", "*");
        }
        if let Some(tag) = etag {
            headers.insert("if-match", tag);
        }
        let auth = signer.authorization(&method, &path, query, &headers);
        let mut url = format!("http://{host}{path}");
        if !query.is_empty() {
            url.push('?');
            url.push_str(query);
        }
        // 共享客户端禁用了代理与重定向。错误响应仅映射状态，不能回传上游地址、签名或原始正文。
        let mut req = st
            .http
            .request(method, url)
            .timeout(Duration::from_secs(8))
            .header("authorization", auth);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(data) = body {
            req = req.body(data);
        }
        let r = req.send().await.map_err(|_| upstream())?;
        match r.status().as_u16() {
            200 => Ok(r),
            403 => Err(Fault::new(
                403,
                "s3_access",
                "对象存储拒绝访问，请核对上游授权",
            )),
            404 => Err(Fault::absent()),
            409 | 412 => Err(Fault::conflict("对象已存在或版本有变化，请刷新后重试")),
            _ => Err(upstream()),
        }
    }
    pub async fn list(
        &self,
        st: &Store,
        prefix: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<V> {
        let mut query = String::new();
        if let Some(token) = cursor {
            query = format!("continuation-token={}&", encode(token, false));
        }
        query.push_str(&format!(
            "list-type=2&max-keys={limit}&prefix={}",
            encode(prefix, false)
        ));
        let raw = bounded(self.send(st, "", &query, None, None).await?, MIB).await?;
        let page: Objects = quick_xml::de::from_reader(raw.as_slice()).map_err(|_| upstream())?;
        let mut rows = vec![];
        for obj in page.contents {
            let key = obj.key.strip_prefix(prefix).ok_or_else(upstream)?;
            if valid_key(key) {
                rows.push(
                    json!({"key":key,"size":obj.size,"modified":obj.last_modified,"etag":obj.etag}),
                );
            }
        }
        let next = if page.is_truncated {
            Some(page.next_continuation_token.ok_or_else(upstream)?)
        } else {
            None
        };
        Ok(json!({"items":rows,"cursor":next}))
    }
    pub async fn read(
        &self,
        st: &Store,
        key: &str,
        etag: Option<&str>,
        remaining: u64,
    ) -> Result<Vec<u8>> {
        bounded(self.send(st, key, "", None, etag).await?, remaining).await
    }
    pub async fn put(&self, st: &Store, key: &str, body: Vec<u8>) -> Result<()> {
        self.send(st, key, "", Some(body), None).await?;
        Ok(())
    }
}

async fn bounded(mut response: Response, remaining: u64) -> Result<Vec<u8>> {
    // 已知响应长度时先检查再接收。分块传输也不能绕过本次额度和单文件限制。
    let check = |n: u64| {
        if n > MIB {
            Err(size_error())
        } else if n > remaining {
            Err(exhausted())
        } else {
            Ok(())
        }
    };
    check(response.content_length().unwrap_or_default())?;
    let mut data = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| upstream())? {
        check((data.len() + chunk.len()) as u64)?;
        data.extend_from_slice(&chunk)
    }
    Ok(data)
}
