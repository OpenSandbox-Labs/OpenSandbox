//! Typed async OpenSandbox sessions. See docs/sdk.md for authentication and timeouts.
use base64::{Engine, engine::general_purpose::STANDARD};
use opensandbox_client as wire;
use serde_json::Value;
use std::time::Duration;
pub use wire::{Error, Reply, Result};

#[derive(Clone)]
pub struct Client(wire::Client);

pub struct Sandbox {
    client: Client,
    session: wire::Sandbox,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    pub pid: u64,
    pub exit_code: u8,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Client {
    pub fn from_env() -> Result<Self> {
        wire::Client::from_env().map(Self)
    }

    fn bind(&self, session: wire::Sandbox) -> Sandbox {
        Sandbox {
            client: self.clone(),
            session,
        }
    }

    pub async fn imports(&self) -> Result<Reply> {
        self.0.imports().await
    }
    pub async fn import_image(&self, name: &str, image: &str, options: Value) -> Result<Reply> {
        self.0.import_image(name, image, options).await
    }
    pub async fn upload_image(
        &self,
        name: &str,
        archive: Vec<u8>,
        options: Value,
    ) -> Result<Reply> {
        self.0.upload_image(name, archive, options).await
    }
    pub async fn import_job(&self, id: &str, action: Option<&str>) -> Result<Reply> {
        self.0.import_job(id, action).await
    }
    pub async fn wait_import(&self, id: &str, timeout: Duration) -> Result<Reply> {
        self.0.wait_import(id, timeout).await
    }
    pub async fn add_registry(
        &self,
        name: &str,
        registry: &str,
        username: &str,
        password: &str,
    ) -> Result<Reply> {
        self.0
            .add_registry(name, registry, username, password)
            .await
    }
    pub async fn remove_registry(&self, id: &str) -> Result<Reply> {
        self.0.remove_registry(id).await
    }
    pub async fn build_template(
        &self,
        team: &str,
        name: &str,
        runtime_config: Value,
    ) -> Result<Reply<String>> {
        self.0
            .build_template(&serde_json::json!({
                "teamID": team, "name": name, "runtimeConfig": runtime_config
            }))
            .await?
            .map(|v| {
                v["templateID"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::local("protocol", "模板构建缺少 ID"))
            })
    }

    pub async fn create(
        &self,
        template: &str,
        lease: Duration,
        idempotency_key: Option<&str>,
    ) -> Result<Reply<Sandbox>> {
        self.create_with_network(template, lease, idempotency_key, Value::Null)
            .await
    }
    // 不指定网络策略时保持原请求体，避免改变默认隔离行为。
    pub async fn create_with_network(
        &self,
        template: &str,
        lease: Duration,
        idempotency_key: Option<&str>,
        network: Value,
    ) -> Result<Reply<Sandbox>> {
        let mut options = serde_json::json!({});
        if !network.is_null() {
            options["network"] = network;
        }
        self.create_with_options(template, lease, idempotency_key, options)
            .await
    }

    /// 创建选项使用网关字段名，支持 volumeMounts、keepWorkspace 和 network。
    pub async fn create_with_options(
        &self,
        template: &str,
        lease: Duration,
        idempotency_key: Option<&str>,
        options: Value,
    ) -> Result<Reply<Sandbox>> {
        if lease.is_zero() || lease.subsec_nanos() != 0 {
            return Err(Error::local("input", "租期应为正整数秒"));
        }
        self.0
            .create_with_options(template, lease.as_secs(), idempotency_key, options)
            .await?
            .map(|session| Ok(self.bind(session)))
    }

    // 创建和执行分开返回结果。即使旧网关忽略了首命令，调用者仍能销毁实例。
    pub async fn create_and_run(
        &self,
        template: &str,
        lease: Duration,
        argv: &[&str],
        timeout: Duration,
    ) -> Result<Reply<(Sandbox, Result<Output>)>> {
        if lease.is_zero()
            || lease.subsec_nanos() != 0
            || !(1..=30000).contains(&timeout.as_millis())
        {
            return Err(Error::local("input", "租期或命令超时无效"));
        }
        self.0
            .create_and_run(template, lease.as_secs(), argv, timeout.as_millis() as u64)
            .await?
            .map(|session| {
                let value = &session.info()["firstCommand"];
                let result = if value.is_null() {
                    Err(Error::local("unsupported", "网关未返回首命令"))
                } else if let Some(error) = value.get("error") {
                    let mut e =
                        Error::local(error["reason"].as_str().unwrap_or("command"), "首命令失败");
                    e.status = error["code"].as_u64().and_then(|n| n.try_into().ok());
                    Err(e)
                } else {
                    decode(serde_json::json!({
                        "pid":value["pid"], "exitCode":value["exitCode"],
                        "stdoutBase64":value["stdout"], "stderrBase64":value["stderr"]
                    }))
                };
                Ok((self.bind(session), result))
            })
    }

    pub async fn resume(&self, id: &str) -> Result<Reply<Sandbox>> {
        self.0
            .connect(id)
            .await?
            .map(|session| Ok(self.bind(session)))
    }

    pub async fn destroy(&self, id: &str) -> Result<Reply<()>> {
        self.0.kill(id).await?.map(|_| Ok(()))
    }
}

impl Sandbox {
    pub fn id(&self) -> &str {
        self.session.id()
    }

    pub async fn write(&self, path: &str, bytes: impl Into<Vec<u8>>) -> Result<Reply<()>> {
        self.session
            .upload(path, bytes.into())
            .await?
            .map(|_| Ok(()))
    }

    pub async fn read(&self, path: &str) -> Result<Reply<Vec<u8>>> {
        self.session.download(path).await
    }

    /// Nonzero exit codes are returned in Output. Transport errors have no synthetic exit code.
    pub async fn run(&self, argv: &[&str], timeout: Duration) -> Result<Reply<Output>> {
        let millis = timeout
            .as_millis()
            .try_into()
            .map_err(|_| Error::local("input", "命令超时过长"))?;
        self.session.exec(argv, millis).await?.map(decode)
    }

    pub async fn pause(&self) -> Result<Reply<()>> {
        self.client.0.pause(self.id()).await?.map(|_| Ok(()))
    }

    // 恢复会轮换数据面令牌。仅在成功后替换当前句柄，失败时保留 ID 供查询和清理。
    pub async fn resume(&mut self) -> Result<Reply<()>> {
        self.client.0.connect(self.id()).await?.map(|session| {
            self.session = session;
            Ok(())
        })
    }

    pub async fn destroy(&self) -> Result<Reply<()>> {
        self.client.destroy(self.id()).await
    }
}

fn decode(value: Value) -> Result<Output> {
    let invalid = || Error::local("protocol", "命令响应格式错误");
    // 无效 UTF-8 在传输层用 Base64 表示。对调用者统一返回原始字节。
    let bytes = |key: &str| match value[key].as_str() {
        Some(text) => Ok(text.as_bytes().to_vec()),
        None => STANDARD
            .decode(value[format!("{key}Base64")].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid()),
    };
    Ok(Output {
        pid: value["pid"].as_u64().ok_or_else(invalid)?,
        exit_code: value["exitCode"]
            .as_u64()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(invalid)?,
        stdout: bytes("stdout")?,
        stderr: bytes("stderr")?,
    })
}

/// 在当前沙箱执行 Git，复用沙箱的网络出口策略。
pub struct Git<'a>(&'a Sandbox);
impl Sandbox {
    pub fn git(&self) -> Git<'_> {
        Git(self)
    }
}
impl Git<'_> {
    async fn command(&self, args: &[&str]) -> Result<Reply<Vec<u8>>> {
        let reply = self.0.run(args, Duration::from_secs(30)).await?;
        if reply.data.exit_code != 0 {
            let mut error = Error::local(
                "git",
                &format!(
                    "{} exited {}: {}",
                    args[0],
                    reply.data.exit_code,
                    String::from_utf8_lossy(&reply.data.stderr)
                ),
            );
            error.request_id = Some(reply.request_id);
            return Err(error);
        }
        reply.map(|o| Ok(o.stdout))
    }
    pub async fn clone(&self, remote: &str, dir: &str) -> Result<Reply<()>> {
        let host = remote
            .strip_prefix("https://")
            .unwrap_or_default()
            .split('/')
            .next()
            .unwrap_or_default();
        if host.is_empty()
            || host.contains('@')
            || remote.contains(['?', '#', '\\'])
            || remote.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(Error::local("input", "需要无凭据的 HTTPS 仓库地址"));
        }
        self.command(&["git", "clone", "--", remote, dir])
            .await?
            .map(|_| Ok(()))
    }
    pub async fn diff(&self, dir: &str) -> Result<Reply<Vec<u8>>> {
        // 对比 HEAD，同时包含暂存和未暂存的已跟踪文件。
        self.command(&["git", "-C", dir, "diff", "--binary", "HEAD", "--"])
            .await
    }
    pub async fn apply(&self, patch: &[u8], dir: &str) -> Result<Reply<()>> {
        // 文件接口相对工作目录寻址，git -C 切换目录后需要绝对路径。
        let temp = self
            .command(&["/bin/busybox", "mktemp", ".git-patch.XXXXXX"])
            .await?;
        let path = std::str::from_utf8(&temp.data)
            .map_err(|_| Error::local("protocol", "临时路径无效"))?
            .trim_end_matches('\n');
        let result = async {
            self.0.write(path, patch).await?;
            let abs = self.command(&["realpath", path]).await?;
            let absolute = std::str::from_utf8(&abs.data)
                .map_err(|_| Error::local("protocol", "绝对路径无效"))?
                .trim_end_matches('\n');
            self.command(&["git", "-C", dir, "apply", "--", absolute])
                .await?
                .map(|_| Ok(()))
        }
        .await;
        let cleanup = self.command(&["rm", "-f", "--", path]).await;
        let reply = result?;
        cleanup?;
        Ok(reply)
    }
    pub async fn branch(&self, name: &str, dir: &str) -> Result<Reply<()>> {
        self.command(&["git", "-C", dir, "switch", "-c", name])
            .await?
            .map(|_| Ok(()))
    }
    pub async fn checkout(&self, name: &str, dir: &str) -> Result<Reply<()>> {
        self.command(&["git", "-C", dir, "switch", "--", name])
            .await?
            .map(|_| Ok(()))
    }
    pub async fn branches(&self, dir: &str) -> Result<Reply<Vec<String>>> {
        self.command(&["git", "-C", dir, "branch", "--format=%(refname:short)"])
            .await?
            .map(|b| {
                Ok(String::from_utf8_lossy(&b)
                    .lines()
                    .map(String::from)
                    .collect())
            })
    }
    pub async fn log(&self, dir: &str, limit: usize) -> Result<Reply<String>> {
        if limit == 0 {
            return Err(Error::local("input", "日志条数必须为正数"));
        }
        self.command(&[
            "git",
            "-C",
            dir,
            "log",
            "--oneline",
            &format!("--max-count={limit}"),
        ])
        .await?
        .map(|b| Ok(String::from_utf8_lossy(&b).into_owned()))
    }
    pub async fn commit(&self, message: &str, dir: &str) -> Result<Reply<()>> {
        // 仅对本次提交补齐缺失身份，保留已有的仓库和用户配置。
        let mut args = vec!["git", "-C", dir];
        for (key, setting) in [
            ("user.name", "user.name=OpenSandbox"),
            ("user.email", "user.email=sandbox@localhost"),
        ] {
            let config = self
                .0
                .run(
                    &["git", "-C", dir, "config", "--get", key],
                    Duration::from_secs(30),
                )
                .await?;
            match config.data.exit_code {
                0 => (),
                1 => args.extend(["-c", setting]),
                _ => return Err(Error::local("git", "读取 Git 身份失败")),
            }
        }
        self.command(&["git", "-C", dir, "add", "-A"]).await?;
        args.extend(["commit", "-m", message]);
        self.command(&args).await?.map(|_| Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_and_exit() {
        let out = decode(
            serde_json::json!({"pid":7,"exitCode":3,"stdoutBase64":"/wA=","stderr":"error"}),
        )
        .unwrap();
        assert_eq!(out.stdout, [255, 0]);
        assert_eq!(out.stderr, b"error");
        assert_eq!(out.exit_code, 3);
        assert!(decode(Value::Null).is_err());
    }
}
