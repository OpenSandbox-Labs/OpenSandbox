//! 只授权 PUT 一个固定长度的分片，客户端没有桶级凭据，也不能自行完成上传。
use super::*;
#[derive(serde::Deserialize)]
struct Upload {
    #[serde(rename = "UploadId")]
    id: String,
}
pub fn multipart_start(key: &str) -> Result<String> {
    wait(async {
        let res = signed(Method::POST, key, &digest([]), "uploads=")?
            .send()
            .await?
            .error_for_status()?;
        let upload: Upload = quick_xml::de::from_str(&res.text().await?)?;
        ensure!(!upload.id.is_empty(), "缺少分片会话");
        Ok(upload.id)
    })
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
pub fn multipart_complete(key: &str, upload: &str, etags: &[String]) -> Result<()> {
    wait(async {
        let mut xml = String::from("<CompleteMultipartUpload>");
        for (i, tag) in etags.iter().enumerate() {
            let tag = tag.trim_matches('"');
            ensure!(
                tag.len() == 32 && tag.bytes().all(|b| b.is_ascii_hexdigit()),
                "无效分片摘要"
            );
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
            .error_for_status()?
            .text()
            .await?;
        ensure!(
            result.contains("<CompleteMultipartUploadResult"),
            "合并分片失败"
        );
        Ok(())
    })
}
pub fn multipart_abort(key: &str, upload: &str) -> Result<()> {
    wait(async {
        let r = signed(Method::DELETE, key, &digest([]), &session(upload))?
            .send()
            .await?;
        ensure!(r.status().is_success() || r.status() == 404, "撤销分片失败");
        Ok(())
    })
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
