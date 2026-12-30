//! OpenSandbox 的 E2B 兼容子集。管理操作用 Client，文件与命令复用 Sandbox 的短期令牌。
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use reqwest::{Method, RequestBuilder, Url, header::HeaderValue};
use serde::Serialize;
use serde_json::{Value, json};
use std::{env, fs, time::Duration};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, Serialize)]
pub struct Error {
    pub reason: String,
    pub message: String,
    pub status: Option<u16>,
    #[serde(rename = "requestID")]
    pub request_id: Option<String>,
}
impl Error {
    pub fn local(reason: &str, message: &str) -> Self {
        Self {
            reason: reason.into(),
            message: message.into(),
            status: None,
            request_id: None,
        }
    }
    fn transport(e: reqwest::Error) -> Self {
        // 不把原始请求、URL、文件路径或凭据放入错误信息。写操作超时后可能已经产生副作用。
        if e.is_timeout() {
            Self::local("timeout", "HTTP 请求超时，结果待核对，请勿直接重试")
        } else {
            Self::local(
                "transport",
                "连接中断或证书不受信，请检查 OPENSANDBOX_URL 和 OPENSANDBOX_CA_CERT",
            )
        }
    }
    fn at(mut self, rid: &str) -> Self {
        self.request_id = Some(rid.into());
        self
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", json!(self))
    }
}
impl std::error::Error for Error {}

#[derive(Serialize)]
pub struct Reply<T = Value> {
    #[serde(rename = "requestID")]
    pub request_id: String,
    #[serde(rename = "nextToken", skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    pub data: T,
}
impl<T> Reply<T> {
    pub fn map<U>(self, convert: impl FnOnce(T) -> Result<U>) -> Result<Reply<U>> {
        let data = convert(self.data).map_err(|e| e.at(&self.request_id))?;
        Ok(Reply {
            request_id: self.request_id,
            next_token: self.next_token,
            data,
        })
    }
}

fn input(message: &str) -> Error {
    Error::local("input", message)
}
fn protocol() -> Error {
    Error::local("protocol", "服务响应不完整或格式错误，操作结果待核对")
}
fn secret(value: &str) -> Option<HeaderValue> {
    // 服务端按可见 ASCII 解析请求头。无效或被裁剪的幂等键可能让同一次创建被重复执行。
    if value.is_empty() || value.trim() != value || !value.bytes().all(|b| (32..=126).contains(&b))
    {
        return None;
    }
    let mut header = HeaderValue::from_str(value).ok()?;
    header.set_sensitive(true);
    Some(header)
}
async fn send(request: RequestBuilder) -> Result<Reply<Vec<u8>>> {
    let mut response = request.send().await.map_err(Error::transport)?;
    let header = |k: &str| {
        response
            .headers()
            .get(k)
            .and_then(|s| s.to_str().ok())
            .map(str::to_owned)
    };
    let rid = header("x-request-id").ok_or_else(protocol)?;
    let next_token = header("x-next-token");
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Error::transport(e).at(&rid))?
    {
        if data.len() + chunk.len() > 16 << 20 {
            return Err(Error::local("size", "响应超过 16 MiB，请分页或减少输出").at(&rid));
        }
        data.extend_from_slice(&chunk);
    }
    if !response.status().is_success() {
        let body: Value = serde_json::from_slice(&data).unwrap_or_default();
        let reason = body["reason"]
            .as_str()
            .or_else(|| body["code"].as_str())
            .unwrap_or("http");
        return Err(Error {
            reason: reason.into(),
            message: body["message"].as_str().unwrap_or("请求失败").into(),
            status: Some(response.status().as_u16()),
            request_id: Some(rid),
        });
    }
    Ok(Reply {
        request_id: rid,
        next_token,
        data,
    })
}
async fn json_request(req: RequestBuilder) -> Result<Reply> {
    send(req).await?.map(|bytes| {
        if bytes.is_empty() {
            Ok(Value::Null)
        } else {
            serde_json::from_slice(&bytes).map_err(|_| protocol())
        }
    })
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    origin: Url,
    key: HeaderValue,
}
#[derive(Serialize)]
pub struct Sandbox {
    #[serde(flatten)]
    info: Value,
    #[serde(skip)]
    client: Client,
    #[serde(skip)]
    token: HeaderValue,
}

fn create_body(template: &str, lease_secs: u64, mut options: Value) -> Result<Value> {
    // 模板和租期取显式参数，保留调用者传入的空挂载列表以覆盖模板绑定。
    let fields = options
        .as_object_mut()
        .ok_or_else(|| input("创建选项须为对象"))?;
    fields.insert("templateID".into(), json!(template));
    fields.insert("timeout".into(), json!(lease_secs));
    Ok(options)
}

#[test]
fn create_volume_options() {
    let mounts = json!([
        {"name":"proj","path":"/home/user"},
        {"name":"data","path":"/mnt/docs","subPath":"docs","readOnly":true}
    ]);
    let body = create_body("base", 300, json!({"volumeMounts":mounts})).unwrap();
    assert_eq!(
        body,
        json!({"templateID":"base","timeout":300,"volumeMounts":mounts})
    );
    let options = json!({"keepWorkspace":true,"volumeMounts":[],"timeout":1});
    let body = create_body("base", 300, options).unwrap();
    assert_eq!(
        body,
        json!({"templateID":"base","timeout":300,"volumeMounts":[],"keepWorkspace":true})
    );
    assert!(create_body("base", 300, json!([])).is_err());
}

impl Client {
    /// 必须显式指定同一个网关。只允许回环明文或验证证书和主机名的 HTTPS。
    pub fn from_env() -> Result<Self> {
        let endpoint = env::var("OPENSANDBOX_URL").map_err(|_| input("需要 OPENSANDBOX_URL"))?;
        let origin = Url::parse(&endpoint).map_err(|_| input("OPENSANDBOX_URL 格式错误"))?;
        let local = matches!(origin.host_str(), Some("127.0.0.1" | "[::1]"));
        if !(origin.scheme() == "https" || (origin.scheme() == "http" && local))
            || origin.host().is_none()
            || endpoint.contains('@')
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(input(
                "OPENSANDBOX_URL 仅支持 HTTPS 或回环 HTTP 地址，不能含账号、路径、查询参数或片段",
            ));
        }
        let key = env::var("E2B_API_KEY")
            .ok()
            .and_then(|s| secret(&s))
            .ok_or_else(|| input("E2B_API_KEY 缺失或格式错误"))?;
        let timeout = env::var("OPENSANDBOX_HTTP_TIMEOUT_SECS")
            .unwrap_or_else(|_| "120".into())
            .parse::<u64>()
            .ok()
            .filter(|v| (1..=604800).contains(v))
            .ok_or_else(|| input("OPENSANDBOX_HTTP_TIMEOUT_SECS 应为 1 到 604800 秒"))?;
        // 重定向和环境代理都可能把管理密钥发往另一个主机。非幂等请求不能隐式重放。
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(timeout));
        if let Some(path) = env::var_os("OPENSANDBOX_CA_CERT") {
            let pem = fs::read(path).map_err(|_| input("无法读取 OPENSANDBOX_CA_CERT"))?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|_| input("OPENSANDBOX_CA_CERT 应为 PEM 根证书"))?;
            if certs.is_empty() {
                return Err(input("OPENSANDBOX_CA_CERT 缺少 PEM 根证书"));
            }
            for cert in certs {
                builder = builder.add_root_certificate(cert)
            }
        }
        let http = builder
            .build()
            .map_err(|_| input("请检查 OPENSANDBOX_CA_CERT 和 TLS 配置"))?;
        Ok(Self { http, origin, key })
    }
    fn control(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, self.origin.join(path).unwrap())
            .header("x-api-key", self.key.clone())
    }
    fn instance(&self, method: Method, sid: &str, action: &str) -> Result<RequestBuilder> {
        if !sid.starts_with("rl-") || !safe_id(sid) {
            return Err(input("沙箱 ID 格式错误"));
        }
        Ok(self.control(method, &format!("sandboxes/{sid}{action}")))
    }
    async fn open(&self, request: RequestBuilder) -> Result<Reply<Sandbox>> {
        json_request(request).await?.map(|mut info| {
            // 两个令牌都不能出现在 JSON、调试输出或凭据缓存中。忽略响应里推荐的域名，始终复用已验证地址。
            let fields = info.as_object_mut().ok_or_else(protocol)?;
            fields.remove("trafficAccessToken");
            let token = fields
                .remove("envdAccessToken")
                .and_then(|v| secret(v.as_str()?))
                .ok_or_else(protocol)?;
            if !fields
                .get("sandboxID")
                .and_then(Value::as_str)
                .is_some_and(safe_id)
            {
                return Err(protocol());
            }
            Ok(Sandbox {
                info,
                client: self.clone(),
                token,
            })
        })
    }
    // 与实例复用同一网关，工作区归属由服务端核验。
    pub async fn imports(&self) -> Result<Reply> {
        json_request(self.control(Method::GET, "template-imports")).await
    }
    pub async fn import_image(&self, name: &str, image: &str, mut options: Value) -> Result<Reply> {
        let obj = options
            .as_object_mut()
            .ok_or_else(|| input("导入选项须为对象"))?;
        obj.insert("name".into(), json!(name));
        obj.insert("image".into(), json!(image));
        json_request(
            self.control(Method::POST, "template-imports")
                .json(&options),
        )
        .await
    }
    pub async fn upload_image(
        &self,
        name: &str,
        archive: Vec<u8>,
        options: Value,
    ) -> Result<Reply> {
        self.upload_reader(name, archive.len() as u64, archive.as_slice(), options)
            .await
    }

    pub async fn upload_reader(
        &self,
        name: &str,
        size: u64,
        mut archive: impl std::io::Read,
        mut options: Value,
    ) -> Result<Reply> {
        if size == 0 {
            return Err(input("请提供非空归档"));
        }
        // 查询参数不传密码、镜像凭证和初始化脚本。
        let mut req = self
            .control(Method::POST, "template-imports/upload")
            .query(&[("name", name)]);
        for (k, v) in options
            .as_object()
            .ok_or_else(|| input("导入选项须为对象"))?
        {
            if !matches!(
                k.as_str(),
                "cpuCount" | "memoryMB" | "diskSizeMB" | "prewarm" | "snapshot" | "description"
            ) {
                return Err(input("不支持的归档参数"));
            }
            req = req.query(&[(k, v)]);
        }
        let read_error = |_| Error::local("io", "无法读取归档");
        if self.imports().await?.data["multipart"] != true {
            if size > 256 << 20 {
                return Err(input("网关归档不能超过 256 MiB"));
            }
            let mut bytes = vec![0; size as usize];
            archive.read_exact(&mut bytes).map_err(read_error)?;
            return json_request(
                req.header("content-type", "application/octet-stream")
                    .body(bytes),
            )
            .await;
        }
        options["name"] = json!(name);
        options["size"] = json!(size);
        let plan = json_request(
            self.control(Method::POST, "template-imports/uploads")
                .json(&options),
        )
        .await?
        .data;
        let id = plan["id"]
            .as_str()
            .filter(|s| safe_id(s))
            .ok_or_else(protocol)?;
        let path = format!("template-imports/uploads/{id}");
        let result = async {
            let part = plan["partSize"]
                .as_u64()
                .filter(|v| (1..=256 << 20).contains(v))
                .ok_or_else(protocol)?;
            let urls = plan["urls"]
                .as_array()
                .filter(|urls| urls.len() as u64 == size.div_ceil(part))
                .ok_or_else(protocol)?;
            let mut etags = Vec::new();
            let mut remaining = size;
            for url in urls {
                // CLI 每次只读一个分片，直接 PUT 不携带网关认证头，也不跟随重定向。
                let mut bytes = vec![0; remaining.min(part) as usize];
                archive.read_exact(&mut bytes).map_err(read_error)?;
                remaining -= bytes.len() as u64;
                let target =
                    Url::parse(url.as_str().ok_or_else(protocol)?).map_err(|_| protocol())?;
                if !target.username().is_empty() || target.password().is_some() {
                    return Err(protocol());
                }
                let res = self
                    .http
                    .put(target)
                    .body(bytes)
                    .send()
                    .await
                    .map_err(Error::transport)?;
                if !res.status().is_success() {
                    return Err(Error::local("storage", "归档分片上传失败"));
                }
                let tag = res
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(protocol)?;
                etags.push(tag.to_owned());
            }
            json_request(
                self.control(Method::POST, &format!("{path}/complete"))
                    .json(&json!({"etags":etags})),
            )
            .await
        }
        .await;
        if result.is_err() {
            let _ = json_request(self.control(Method::DELETE, &path)).await;
        }
        result
    }
    pub async fn import_job(&self, id: &str, action: Option<&str>) -> Result<Reply> {
        if !safe_id(id) {
            return Err(input("无效的任务 ID"));
        }
        let path = format!("template-imports/{id}");
        let req = match action {
            None => self.control(Method::GET, &path),
            Some("memory") => self.control(Method::GET, &format!("{path}/memory")),
            Some(op @ ("retry" | "check" | "stop")) => self
                .control(Method::POST, &format!("{path}/{op}"))
                .json(&json!({})),
            _ => return Err(input("无效的任务操作")),
        };
        json_request(req).await
    }
    pub async fn wait_import(&self, id: &str, timeout: Duration) -> Result<Reply> {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            let job = self.import_job(id, None).await?;
            match job.data["status"].as_str() {
                Some("ready") => return Ok(job),
                Some("failed") => {
                    return Err(Error::local(
                        "import",
                        job.data["error"].as_str().unwrap_or("导入失败"),
                    ));
                }
                Some("queued" | "building") => {
                    tokio::time::sleep(
                        Duration::from_secs(1).min(timeout.saturating_sub(start.elapsed())),
                    )
                    .await
                }
                _ => return Err(protocol()),
            }
        }
        Err(Error::local("timeout", "镜像导入尚未完成"))
    }
    pub async fn add_registry(
        &self,
        name: &str,
        registry: &str,
        username: &str,
        password: &str,
    ) -> Result<Reply> {
        json_request(self.control(Method::POST,"template-imports/credentials").json(&json!({"name":name,"registry":registry,"username":username,"password":password}))).await
    }
    pub async fn remove_registry(&self, id: &str) -> Result<Reply> {
        if !safe_id(id) {
            return Err(input("无效的凭证 ID"));
        }
        json_request(self.control(
            Method::DELETE,
            &format!("template-imports/credentials/{id}"),
        ))
        .await
    }
    pub async fn build_template(&self, body: &Value) -> Result<Reply> {
        json_request(
            self.control(Method::POST, "pop/2026-08-20/templates")
                .json(body),
        )
        .await
    }
    pub async fn create(
        &self,
        template: &str,
        lease_secs: u64,
        idempotency_key: Option<&str>,
    ) -> Result<Reply<Sandbox>> {
        self.create_with_network(template, lease_secs, idempotency_key, Value::Null)
            .await
    }
    // 不指定网络策略时保持原请求体，避免改变默认隔离行为。
    pub async fn create_with_network(
        &self,
        template: &str,
        lease_secs: u64,
        idempotency_key: Option<&str>,
        network: Value,
    ) -> Result<Reply<Sandbox>> {
        let mut options = json!({});
        if !network.is_null() {
            options["network"] = network;
        }
        self.create_with_options(template, lease_secs, idempotency_key, options)
            .await
    }
    pub async fn create_with_options(
        &self,
        template: &str,
        lease_secs: u64,
        idempotency_key: Option<&str>,
        options: Value,
    ) -> Result<Reply<Sandbox>> {
        let body = create_body(template, lease_secs, options)?;
        let mut req = self.control(Method::POST, "sandboxes").json(&body);
        if let Some(key) = idempotency_key {
            req = req.header(
                "idempotency-key",
                secret(key)
                    .filter(|_| key.len() <= 128)
                    .ok_or_else(|| input("幂等键需要 1 到 128 字节的有效请求头"))?,
            );
        }
        self.open(req).await
    }
    // 命令只随创建提交一次，不能重放可能有副作用的请求。
    pub async fn create_and_run(
        &self,
        template: &str,
        lease_secs: u64,
        argv: &[&str],
        timeout_ms: u64,
    ) -> Result<Reply<Sandbox>> {
        let (cmd, args) = argv.split_first().ok_or_else(|| input("缺少首命令"))?;
        let body = json!({"templateID":template,"timeout":lease_secs,
            "firstCommand":{"cmd":cmd,"args":args,"timeoutMs":timeout_ms}});
        self.open(self.control(Method::POST, "sandboxes").json(&body))
            .await
    }

    pub async fn list(&self, limit: u16, next_token: Option<&str>) -> Result<Reply> {
        let mut req = self
            .control(Method::GET, "sandboxes")
            .query(&[("limit", limit)]);
        if let Some(token) = next_token {
            req = req.query(&[("nextToken", token)]);
        }
        json_request(req).await
    }
    pub async fn info(&self, sid: &str) -> Result<Reply> {
        json_request(self.instance(Method::GET, sid, "")?).await
    }
    /// 只读采样，不连接或唤醒沙箱。先检查网络诊断权限再读取其余会话数据。
    pub async fn diagnostics(&self, sid: &str) -> Result<Reply> {
        let network = json_request(self.instance(Method::GET, sid, "/network")?).await?;
        let active = network.data["state"] == "running" && network.data["sleepMode"] != "light";
        let (processes, resources) = if active {
            let commands = json_request(self.instance(Method::GET, sid, "/commands")?).await?;
            // 进程参数和环境变量可能携带凭据，只选取诊断必需的状态字段。
            let processes = commands.data["processes"].as_array().ok_or_else(protocol)?
                .iter().map(|p|json!({
                    "pid":p["pid"],"running":p["running"],"pty":p["pty"],
                    "exitCode":p["exitCode"],"stdoutBytes":p["stdoutBytes"],"stderrBytes":p["stderrBytes"]
                })).collect();
            let metrics =
                json_request(self.instance(Method::GET, sid, "/metrics?range=15")?).await?;
            let latest = metrics
                .data
                .as_array()
                .ok_or_else(protocol)?
                .last()
                .cloned()
                .unwrap_or_default();
            (Value::Array(processes), latest)
        } else {
            (Value::Null, Value::Null)
        };
        network.map(|net| {
            Ok(json!({
                "sandboxID":sid,"state":net["state"],"sleepMode":net["sleepMode"],
                "processes":processes,"resources":resources,"network":net
            }))
        })
    }
    pub async fn renew(&self, sid: &str, lease_secs: u64) -> Result<Reply> {
        json_request(
            self.instance(Method::POST, sid, "/timeout")?
                .json(&json!({"timeout":lease_secs})),
        )
        .await
    }
    pub async fn pause(&self, sid: &str) -> Result<Reply> {
        json_request(self.instance(Method::POST, sid, "/pause")?).await
    }
    pub async fn connect(&self, sid: &str) -> Result<Reply<Sandbox>> {
        self.open(self.instance(Method::POST, sid, "/connect")?)
            .await
    }
    pub async fn resize(
        &self,
        sid: &str,
        cpu: Option<f64>,
        memory_mb: Option<u32>,
        disk_mb: Option<u32>,
    ) -> Result<Reply> {
        if cpu.is_some_and(|v| !v.is_finite()) {
            return Err(input("CPU 核数无效"));
        }
        let mut shape = json!({"cpuCount":cpu,"memoryMB":memory_mb,"diskSizeMB":disk_mb});
        shape.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        json_request(
            self.instance(Method::PATCH, sid, "/resources")?
                .json(&shape),
        )
        .await
    }
    pub async fn snapshot(&self, sid: &str, name: &str) -> Result<Reply> {
        json_request(
            self.instance(Method::POST, sid, "/snapshots")?
                .json(&json!({"name":name})),
        )
        .await
    }
    pub async fn delete_snapshot(&self, id: &str) -> Result<Reply> {
        // 保留旧快照 ID，避免升级客户端后无法清理存量快照。
        let uuid = id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        if !uuid && !(id.starts_with("snap-") && safe_id(id)) {
            return Err(input("请使用快照返回的 id 字段"));
        }
        json_request(self.control(Method::DELETE, &format!("snapshots/{id}"))).await
    }
    pub async fn kill(&self, sid: &str) -> Result<Reply> {
        json_request(self.instance(Method::DELETE, sid, "")?).await
    }
}
fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

impl Sandbox {
    pub fn id(&self) -> &str {
        self.info["sandboxID"].as_str().unwrap()
    }
    pub fn info(&self) -> &Value {
        &self.info
    }
    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .http
            .request(method, self.client.origin.join(path).unwrap())
            .header("e2b-sandbox-id", self.id())
            .header("x-access-token", self.token.clone())
    }
    pub async fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Reply> {
        if bytes.len() > 1 << 20 {
            return Err(input("单文件上限为 1 MiB"));
        }
        json_request(
            self.request(Method::POST, "files")
                .query(&[("path", path)])
                .header("content-type", "application/octet-stream")
                .body(bytes),
        )
        .await
    }
    pub async fn download(&self, path: &str) -> Result<Reply<Vec<u8>>> {
        send(self.request(Method::GET, "files").query(&[("path", path)])).await
    }
    /// 按原始 argv 执行，不通过本地或远端 shell 拼接参数。
    pub async fn exec(&self, argv: &[&str], timeout_ms: u64) -> Result<Reply> {
        let (cmd, args) = argv.split_first().ok_or_else(|| input("需要可执行命令"))?;
        if !(1..=604800000).contains(&timeout_ms) {
            return Err(input("命令超时应为 1 到 604800000 毫秒"));
        }
        let body = json!({"process":{"cmd":cmd,"args":args}}).to_string();
        let mut frame = vec![0];
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(body.as_bytes());
        send(
            self.request(Method::POST, "process.Process/Start")
                .header("content-type", "application/connect+json")
                .header("connect-protocol-version", "1")
                .header("connect-timeout-ms", timeout_ms)
                .body(frame),
        )
        .await?
        .map(decode)
    }
}

fn decode(bytes: Vec<u8>) -> Result<Value> {
    let mut rest = bytes.as_slice();
    let mut buffers = [Vec::new(), Vec::new()];
    let mut pid = None;
    let mut exit = None;
    // 必须收到进程退出事件及尾帧。传输中断、鉴权撤销、读流错误均不能伪造进程退出码。
    while let Some((header, body)) = rest.split_at_checked(5) {
        let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        let (packet, tail) = body.split_at_checked(length).ok_or_else(protocol)?;
        let v: Value = serde_json::from_slice(packet).map_err(|_| protocol())?;
        if header[0] == 2 {
            if !v["error"].is_null() {
                return Err(Error::local(
                    v["error"]["code"].as_str().unwrap_or("stream"),
                    "命令流中断，请核对原任务状态",
                ));
            }
            if !tail.is_empty() || !v.is_object() {
                return Err(protocol());
            }
            let mut result =
                json!({"pid":pid.ok_or_else(protocol)?,"exitCode":exit.ok_or_else(protocol)?});
            for (k, buf) in ["stdout", "stderr"].into_iter().zip(buffers) {
                match String::from_utf8(buf) {
                    Ok(s) => result[k] = Value::String(s),
                    Err(err) => {
                        result[format!("{k}Base64")] = Value::String(B64.encode(err.as_bytes()))
                    }
                }
            }
            return Ok(result);
        }
        if header[0] != 0 || exit.is_some() {
            return Err(protocol());
        }
        let event = &v["event"];
        if pid.is_none() {
            pid = Some(event["start"]["pid"].as_u64().ok_or_else(protocol)?)
        } else if let Some(code) = event["end"]["exitCode"].as_u64() {
            exit = Some(u8::try_from(code).map_err(|_| protocol())?)
        } else {
            let mut found = false;
            for (k, buf) in ["stdout", "stderr"].into_iter().zip(&mut buffers) {
                if let Some(s) = event["data"][k].as_str() {
                    B64.decode_vec(s, buf).map_err(|_| protocol())?;
                    found = true;
                }
            }
            if !found {
                return Err(protocol());
            }
        }
        rest = tail;
    }
    Err(protocol())
}
