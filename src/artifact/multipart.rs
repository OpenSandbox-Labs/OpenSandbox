//! 系统制品由服务端完成分片上传。租户客户端只获得单个固定长度分片的 PUT 授权。
use super::*;
#[derive(serde::Deserialize)]
struct Upload {
    #[serde(rename = "UploadId")]
    id: String,
}
async fn xml_body(mut response: reqwest::Response) -> Result<String> {
    ensure!(
        response.status() == 200,
        "分片操作失败 {}",
        response.status()
    );
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(data.len() + chunk.len() <= 64 << 10, "分片响应过大");
        data.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8(data)?)
}

pub fn multipart_start(key: &str) -> Result<String> {
    wait(start(key))
}
async fn start(key: &str) -> Result<String> {
    ensure!(valid_key(key), "制品对象名无效");
    let res = signed(Method::POST, key, &digest([]), "uploads=")?
        .send()
        .await?
        .error_for_status()?;
    let upload: Upload = quick_xml::de::from_str(&xml_body(res).await?)?;
    ensure!(!upload.id.is_empty(), "缺少分片会话");
    Ok(upload.id)
}

pub fn upload_endpoint() -> Result<Url> {
    let endpoint = Url::parse(
        &env::var("OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT").or_else(|_| env::var(ENDPOINT))?,
    )?;
    ensure!(
        endpoint.path() == "/"
            && endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none()
            && (endpoint.scheme() == "https"
                || (endpoint.scheme() == "http"
                    && matches!(
                        endpoint.host_str(),
                        Some("127.0.0.1" | "localhost" | "[::1]")
                    ))),
        "请配置 HTTPS 或回环地址"
    );
    Ok(endpoint)
}

pub fn multipart_url(key: &str, upload: &str, part: u32, size: u64) -> Result<String> {
    let endpoint = upload_endpoint()?;
    let bucket = store::env_or("OPENSANDBOX_ARTIFACT_BUCKET", "opensandbox");
    ensure!(
        valid_key(key) && valid_key(&bucket) && !bucket.contains('/'),
        "对象路径无效"
    );
    let path = format!("/{}/{}", encode(&bucket, false), encode(key, true));
    let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let host = &endpoint[url::Position::BeforeHost..url::Position::AfterPort];
    let signer = Signer {
        region: "us-east-1",
        access: &store::secret("artifact-access")?,
        secret: &store::secret("artifact-secret")?,
    };
    let credential = encode(
        &format!(
            "{}/{}/us-east-1/s3/aws4_request",
            signer.access,
            &timestamp[..8]
        ),
        false,
    );
    let query = format!(
        "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={credential}&X-Amz-Date={timestamp}&X-Amz-Expires=3600&X-Amz-SignedHeaders=content-length%3Bhost&partNumber={part}&uploadId={}",
        encode(upload, false)
    );
    let request = format!(
        "PUT\n{path}\n{query}\ncontent-length:{size}\nhost:{host}\n\ncontent-length;host\nUNSIGNED-PAYLOAD"
    );
    let signature = signer.signature(&timestamp, &request);
    Ok(format!(
        "{}?{query}&X-Amz-Signature={signature}",
        endpoint.join(&path)?
    ))
}
fn session(upload: &str) -> String {
    format!("uploadId={}", encode(upload, false))
}
fn etag(tag: &str) -> Result<&str> {
    let tag = tag.trim_matches('"');
    ensure!(
        tag.len() == 32 && tag.bytes().all(|b| b.is_ascii_hexdigit()),
        "无效分片摘要"
    );
    Ok(tag)
}

pub fn multipart_complete(key: &str, upload: &str, etags: &[String]) -> Result<()> {
    wait(complete(key, upload, etags))
}
async fn complete(key: &str, upload: &str, etags: &[String]) -> Result<()> {
    ensure!(valid_key(key), "制品对象名无效");
    let mut xml = String::from("<CompleteMultipartUpload>");
    for (i, tag) in etags.iter().enumerate() {
        let tag = etag(tag)?;
        xml.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>\"{tag}\"</ETag></Part>",
            i + 1
        ));
    }
    xml.push_str("</CompleteMultipartUpload>");
    let result = signed(Method::POST, key, &digest(&xml), &session(upload))?
        .body(xml)
        .send()
        .await?
        .error_for_status()?;
    // S3 可能在 HTTP 200 中返回 Error XML，不能仅依赖状态码。
    let body = xml_body(result).await?;
    let mut reader = quick_xml::Reader::from_str(&body);
    let root = loop {
        use quick_xml::events::Event;
        match reader.read_event()? {
            Event::Start(node) | Event::Empty(node) => break node,
            Event::Eof => anyhow::bail!("缺少合并结果"),
            _ => continue,
        }
    };
    ensure!(
        root.local_name().as_ref() == b"CompleteMultipartUploadResult",
        "合并分片失败"
    );
    Ok(())
}
pub fn multipart_abort(key: &str, upload: &str) -> Result<()> {
    wait(abort(key, upload))
}
async fn abort(key: &str, upload: &str) -> Result<()> {
    ensure!(valid_key(key), "制品对象名无效");
    let r = signed(Method::DELETE, key, &digest([]), &session(upload))?
        .send()
        .await?;
    ensure!(r.status().is_success() || r.status() == 404, "撤销分片失败");
    Ok(())
}
pub fn object_size(key: &str) -> Result<u64> {
    wait(async {
        let res = request(Method::HEAD, key, &digest([]))?
            .send()
            .await?
            .error_for_status()?;
        Ok(res
            .headers()
            .get("content-length")
            .ok_or_else(|| anyhow::anyhow!("缺少归档长度"))?
            .to_str()?
            .parse()?)
    })
}

// 每次只保留一个分片，签名和整文件摘要均来自实际发送的字节。
// 不使用浏览器预签名地址，避免系统制品暴露给租户上传端点。
const PART: u64 = 16 << 20;

pub(super) async fn put_file(
    key: &str,
    mut file: tokio::fs::File,
    metadata: std::fs::Metadata,
    expected: Option<&str>,
) -> Result<String> {
    let size = metadata.len();
    let count = size.div_ceil(PART);
    ensure!(count <= 10_000, "制品超出分片上限");
    let upload = start(key).await?;
    let result = async {
        let mut hash = Sha256::new();
        let mut tags = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut data = vec![0; (size - i * PART).min(PART) as usize];
            file.read_exact(&mut data).await?;
            hash.update(&data);
            let query = format!("partNumber={}&{}", i + 1, session(&upload));
            let response = signed(Method::PUT, key, &digest(&data), &query)?
                .body(data)
                .send()
                .await?;
            ensure!(
                response.status() == 200,
                "分片上传失败 {}",
                response.status()
            );
            let tag = response
                .headers()
                .get(reqwest::header::ETAG)
                .ok_or_else(|| anyhow::anyhow!("分片缺少 ETag"))?
                .to_str()?;
            tags.push(etag(tag)?.to_owned());
        }
        // Complete 是对象可见的提交点。检查期间发生的本地变更和已知内容地址，
        // 防止失败重试时同一对象名下留下错误内容。
        let current = file.metadata().await?;
        ensure!(
            current.len() == size && current.modified()? == metadata.modified()?,
            "上传期间制品发生变化"
        );
        let sha = hex::encode(hash.finalize());
        ensure!(expected.is_none_or(|s| s == sha), "待上传制品摘要不一致");
        complete(key, &upload, &tags).await?;
        Ok::<_, anyhow::Error>(sha)
    }
    .await;
    if result.is_err() && abort(key, &upload).await.is_err() {
        return result.map_err(|e| e.context("制品上传失败且未能撤销分片"));
    }
    result
}
