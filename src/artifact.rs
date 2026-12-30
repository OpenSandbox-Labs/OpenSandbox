//! 系统制品只使用部署方指定的桶，禁止沿用租户上传授权。
mod gc;
mod range;
pub(crate) use range::read_range;
mod multipart;
use crate::{
    model::digest,
    s3::client::{Signer, encode, valid_key},
    store,
};
use anyhow::{Result, ensure};
pub use multipart::*;
use reqwest::{Method, RequestBuilder, Url};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, future::Future, path::Path, sync::LazyLock, time::Duration};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const ENDPOINT: &str = "OPENSANDBOX_ARTIFACT_ENDPOINT";
pub fn enabled() -> bool {
    env::var_os(ENDPOINT).is_some_and(|v| !v.is_empty())
}

fn request(method: Method, key: &str, payload: &str) -> Result<RequestBuilder> {
    ensure!(valid_key(key), "制品对象名无效");
    signed(method, key, payload, "")
}
fn signed(method: Method, key: &str, payload: &str, query: &str) -> Result<RequestBuilder> {
    let endpoint = Url::parse(&env::var(ENDPOINT)?)?;
    ensure!(
        matches!(endpoint.scheme(), "http" | "https")
            && endpoint.path() == "/"
            && endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "制品存储端点无效"
    );
    let bucket = store::env_or("OPENSANDBOX_ARTIFACT_BUCKET", "opensandbox");
    ensure!(valid_key(&bucket) && !bucket.contains('/'), "制品桶名无效");
    let path = if key.is_empty() {
        format!("/{}", encode(&bucket, false))
    } else {
        format!("/{}/{}", encode(&bucket, false), encode(key, true))
    };
    let host = &endpoint[url::Position::BeforeHost..url::Position::AfterPort];
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let headers = BTreeMap::from([
        ("host", host),
        ("x-amz-content-sha256", payload),
        ("x-amz-date", timestamp.as_str()),
    ]);
    let signer = Signer {
        region: "us-east-1",
        access: &store::secret("artifact-access")?,
        secret: &store::secret("artifact-secret")?,
    };
    let auth = signer.authorization(&method, &path, query, &headers);
    // 只有同一个 I/O 驱动上的分块操作才能复用连接。同步上传可能阻塞调用者的
    // 单线程运行时，若从它的池中取连接，请求和驱动会互相等待。
    let client = match LazyLock::get(&TRANSFER) {
        Some(Ok((io, client)))
            if tokio::runtime::Handle::try_current().is_ok_and(|h| h.id() == io.handle().id()) =>
        {
            client.clone()
        }
        _ => new_client()?,
    };
    let mut url = endpoint.join(&path)?;
    if !query.is_empty() {
        url.set_query(Some(query))
    }
    let mut req = client.request(method, url).header("authorization", auth);
    for (name, value) in headers {
        req = req.header(name, value);
    }
    Ok(req)
}

pub async fn put_async(key: &str, path: &Path) -> Result<String> {
    upload_file(key, path, None).await
}

pub(crate) fn put_verified(key: &str, path: &Path, expected: &str) -> Result<String> {
    wait(upload_file(key, path, Some(expected)))
}

async fn upload_file(key: &str, path: &Path, expected: Option<&str>) -> Result<String> {
    ensure!(valid_key(key), "制品对象名无效");
    // 同一文件描述符计算摘要并回卷上传，由 S3 校验传输期间文件是否变化。
    let mut file = tokio::fs::File::open(path).await?;
    let metadata = file.metadata().await?;
    if metadata.len() > 128 << 20 {
        return multipart::put_file(key, file, metadata, expected).await;
    }
    let mut sha = Sha256::new();
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    let hash = hex::encode(sha.finalize());
    ensure!(expected.is_none_or(|s| s == hash), "待上传制品摘要不一致");
    file.rewind().await?;
    let res = request(Method::PUT, key, &hash)?
        .header("content-length", metadata.len())
        .body(file)
        .send()
        .await?;
    ensure!(res.status().is_success(), "上传制品失败 {}", res.status());
    Ok(hash)
}
pub async fn get_async(key: &str, path: &Path, sha: &str) -> Result<()> {
    get_limited_async(key, path, sha, u64::MAX).await
}
pub async fn get_limited_async(key: &str, path: &Path, sha: &str, remaining: u64) -> Result<()> {
    download(key, path, Some(sha), remaining).await.map(|_| ())
}
pub async fn get_upload(key: &str, path: &Path, size: u64) -> Result<String> {
    download(key, path, None, size).await
}
async fn download(
    key: &str,
    path: &Path,
    expected: Option<&str>,
    mut remaining: u64,
) -> Result<String> {
    let mut res = request(Method::GET, key, &digest([]))?.send().await?;
    ensure!(res.status() == 200, "下载制品失败 {}", res.status());
    // 下载中断或错版时不能替换上一次已验证的缓存。
    let tmp =
        tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?.into_temp_path();
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut hash = Sha256::new();
    while let Some(chunk) = res.chunk().await? {
        // 解包前也限制落盘字节，避免异常对象耗尽 Worker 空间。
        ensure!(chunk.len() as u64 <= remaining, "制品超出下载上限");
        remaining -= chunk.len() as u64;
        hash.update(&chunk);
        file.write_all(&chunk).await?;
    }
    let sha = hex::encode(hash.finalize());
    if let Some(expected) = expected {
        ensure!(sha == expected, "制品 SHA-256 校验失败");
    } else {
        ensure!(remaining == 0, "上传归档长度不符");
    }
    file.flush().await?;
    file.sync_all().await?;
    tmp.persist(path)?;
    Ok(sha)
}
pub async fn exists_async(key: &str) -> Result<bool> {
    let status = request(Method::HEAD, key, &digest([]))?
        .send()
        .await?
        .status();
    ensure!(status == 200 || status == 404, "查询制品失败 {status}");
    Ok(status == 200)
}
pub async fn remove_async(key: &str) -> Result<()> {
    let status = request(Method::DELETE, key, &digest([]))?
        .send()
        .await?
        .status();
    ensure!(
        status.is_success() || status == 404,
        "删除制品失败 {status}"
    );
    Ok(())
}

fn new_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(900))
        .build()
}

static TRANSFER: LazyLock<Result<(tokio::runtime::Runtime, reqwest::Client)>> =
    LazyLock::new(|| {
        let io = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        Ok((io, new_client()?))
    });

// 构建与检查点也会在已有 Tokio 上下文内同步调用，独立线程避免嵌套运行时。
pub(crate) fn wait<T: Send>(future: impl Future<Output = Result<T>> + Send) -> Result<T> {
    let (io, _) = TRANSFER
        .as_ref()
        .map_err(|_| anyhow::anyhow!("制品传输线程初始化失败"))?;
    if tokio::runtime::Handle::try_current().is_err() {
        return io.block_on(future);
    }
    std::thread::scope(|s| {
        s.spawn(move || io.block_on(future))
            .join()
            .map_err(|_| anyhow::anyhow!("制品传输线程异常"))?
    })
}
pub fn put(key: &str, path: &Path) -> Result<String> {
    wait(put_async(key, path))
}
pub fn get(key: &str, path: &Path, sha: &str) -> Result<()> {
    wait(get_async(key, path, sha))
}
pub fn remove(key: &str) -> Result<()> {
    wait(remove_async(key))
}
pub fn exists(key: &str) -> Result<bool> {
    wait(exists_async(key))
}

pub async fn command(args: &[String]) -> Result<()> {
    match args {
        [op, rest @ ..] if op == "gc" => return gc::run(rest).await,
        [op, key, path] if op == "put" => println!("{}", put_async(key, Path::new(path)).await?),
        [op, key, path, sha] if op == "get" => get_async(key, Path::new(path), sha).await?,
        [op, key] if op == "remove" => remove_async(key).await?,
        _ => anyhow::bail!("artifact put KEY PATH | get KEY PATH SHA256 | remove KEY"),
    }
    Ok(())
}

// 可变入口只有签名清单，不把对象存储返回的摘要当成信任根。限制未验签数据大小。
pub(crate) fn signed_index(key: &str) -> Result<Option<Vec<u8>>> {
    wait(async {
        let mut res = request(Method::GET, key, &digest([]))?.send().await?;
        if res.status() == 404 {
            return Ok(None);
        }
        ensure!(res.status() == 200, "获取分发清单失败 {}", res.status());
        let mut data = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            ensure!(data.len() + chunk.len() <= 4 << 20, "镜像清单过大");
            data.extend_from_slice(&chunk);
        }
        Ok(Some(data))
    })
}
pub(crate) fn get_bounded(key: &str, path: &Path, sha: &str, limit: u64) -> Result<()> {
    wait(get_limited_async(key, path, sha, limit))
}
