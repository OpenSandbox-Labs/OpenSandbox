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
        if lease.is_zero() || lease.subsec_nanos() != 0 {
            return Err(Error::local("input", "租期应为正整数秒"));
        }
        self.0
            .create(template, lease.as_secs(), idempotency_key)
            .await?
            .map(|session| Ok(self.bind(session)))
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
