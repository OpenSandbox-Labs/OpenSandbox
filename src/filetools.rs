//! 文件传输沿用 Guest 内的目录描述符和原子发布，API 与 Worker 不解析宿主路径。
mod delivery;
mod links;
mod watch;

pub use delivery::claim_upload;
pub use links::{Grant, check_link, direct_sdk, resolve};

use crate::{auth::header, gateway::*, model::*, quota, store::Store};
use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Multipart, Request},
    http::{HeaderValue, StatusCode},
    response::Response,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value as V, json};

pub async fn expire(st: &Store) -> Result<()> {
    sqlx::query("DELETE FROM objects WHERE kind='s3' AND (data->>'expiresAt')::float8<=$1")
        .bind(now())
        .execute(&st.db)
        .await?;
    for table in ["file_links", "file_blobs"] {
        sqlx::query(&format!("DELETE FROM {table} WHERE expires <= $1"))
            .bind(now())
            .execute(&st.db)
            .await?;
    }
    Ok(())
}

pub async fn dispatch(c: &Call, p: &[&str]) -> Result<Response> {
    if c.user.access == "viewer"
        || c.user.admin()
        || (p.first() == Some(&"sandboxes") && Some(c.sid.as_str()) != p.get(1).copied())
    {
        return Err(Fault::denied());
    }
    match (c.method.as_str(), p) {
        ("GET", ["files"] | ["sandboxes", _, "files"]) => download(c).await,
        ("POST", ["files"]) => upload(c).await,
        ("POST", ["filesystem.Filesystem", "WatchDir"]) => watch::stream(c).await,
        ("GET", ["sandboxes", _, "files", "changes"]) => watch::changes(c).await,
        (
            "POST",
            [
                "sandboxes",
                _,
                "files",
                action @ ("find" | "replace" | "permissions"),
            ],
        ) => {
            let b = c.body()?;
            let path = &b["path"];
            let task = match *action {
                "find" => {
                    json!({"op":"Find","path":path,"pattern":b["pattern"],"depth":int(&b["depth"],8,1,8)?})
                }
                "replace" => {
                    json!({"op":"Replace","path":path,"find":b["find"],"replace":b["replace"],"version":revision(&b)?})
                }
                _ => {
                    if b["mode"].is_null() && b["owner"].is_null() && b["group"].is_null() {
                        return Err(Fault::bad("需要指定权限或属主"));
                    }
                    if !b["mode"].is_null() {
                        int(&b["mode"], 0, 0, 0o777)?;
                    }
                    json!({"op":"Permissions","path":path,"owner":b["owner"],"group":b["group"],"mode":b["mode"],"version":revision(&b)?})
                }
            };
            Ok(ok(c.guest(task).await?))
        }
        (_, ["sandboxes", _, "file-links", tail @ ..]) => links::manage(c, tail).await,
        _ => delivery::manage(c, p).await,
    }
}

fn revision(b: &V) -> Result<Option<&str>> {
    if b.get("version").is_none() {
        return Ok(None);
    }
    b["version"]
        .as_str()
        .filter(|s| s.len() <= 144)
        .map(Some)
        .ok_or_else(|| Fault::bad("文件版本无效"))
}

// 对外授权只绑定无歧义的绝对文件名。普通 SDK 仍由 Guest 支持相对路径。
pub(crate) async fn file_info(c: &Call, path: &str, writing: bool) -> Result<V> {
    let parts = path
        .strip_prefix('/')
        .unwrap_or("")
        .split('/')
        .collect::<Vec<_>>();
    if !(3..=64).contains(&parts.len())
        || path.len() > 1024
        || path.chars().any(char::is_control)
        || parts
            .iter()
            .any(|p| matches!(*p, "" | "." | "..") || p.len() > 255)
        || !(parts.starts_with(&["home", "user"]) || parts[0] == "mnt")
    {
        return Err(Fault::bad("请指定工作目录或挂载卷下的规范绝对文件路径"));
    }
    if path.starts_with("/mnt/") {
        let s = c.st.get(&c.user.team, &c.sid).await?;
        if !s.cfg.mounts.iter().any(|m| {
            path.strip_prefix(&m.path)
                .is_some_and(|v| v.starts_with('/'))
                && (!writing || !m.read_only)
        }) {
            return Err(Fault::denied());
        }
    }
    // 签发和分段上传前拒绝目录及符号链接；仅上传允许新建文件。
    // 最终操作仍由 Guest 重新打开目录描述符，不能依赖此刻的检查。
    match c
        .job(&c.sid, "observe", json!({"op":"FileInfo","path":path}))
        .route(&c.st)
        .await
    {
        Err(e) if writing && e.code == 404 && e.reason == "guest" => Ok(json!({"version":""})),
        other => other,
    }
}
fn size_error() -> Fault {
    Fault::new(413, "size", "文件超过授权大小或单次传输上限 1 MiB")
}
fn decode(v: &V) -> Result<Vec<u8>> {
    B64.decode(v["data"].as_str().ok_or_else(Fault::busy)?)
        .map_err(|_| Fault::worker("文件响应无效"))
}

async fn upload(c: &Call) -> Result<Response> {
    let kind = header(&c.headers, "content-type");
    let path = c.q("path");
    let limit = c.file_link.as_ref().map_or(MIB, |g| g.max_bytes);
    let mut files = Vec::new();
    // SDK 的 gzip 只用于单文件字节流。按解压后的字节计费和限额，避免压缩数据绕过短链上限。
    if c.headers.contains_key("content-encoding") {
        use std::io::Read;
        if c.headers.get_all("content-encoding").iter().count() != 1
            || !header(&c.headers, "content-encoding").eq_ignore_ascii_case("gzip")
            || kind.split(';').next() != Some("application/octet-stream")
        {
            return Err(Fault::bad("仅支持 gzip 单文件上传"));
        }
        let mut data = Vec::new();
        flate2::read::MultiGzDecoder::new(c.raw.as_ref())
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|_| Fault::bad("gzip 文件无效"))?;
        files.push((path.to_owned(), Bytes::from(data)));
    } else if kind.starts_with("multipart/form-data") {
        let req = Request::builder()
            .header("content-type", kind)
            .body(Body::from(c.raw.clone()))
            .map_err(|_| Fault::bad("上传请求无效"))?;
        let mut form = Multipart::from_request(req, &())
            .await
            .map_err(|_| Fault::bad("上传格式无效"))?;
        while let Some(field) = form
            .next_field()
            .await
            .map_err(|_| Fault::bad("文件字段无效"))?
        {
            if field.name() != Some("file")
                || files.len() >= 32
                || (!path.is_empty() && !files.is_empty())
            {
                return Err(Fault::bad(
                    "指定路径仅支持单文件，批量上传最多 32 个 file 字段",
                ));
            }
            // SDK 多文件写入将各自路径放在 filename。短链已经锁定 path，不信任 filename。
            let target = if path.is_empty() {
                field.file_name().unwrap_or("")
            } else {
                path
            };
            let target = target.to_owned();
            let data = field.bytes().await.map_err(|_| Fault::bad("文件无效"))?;
            files.push((target, data));
        }
    } else {
        files.push((path.to_owned(), c.raw.clone()));
    }
    if files.is_empty() || files.iter().any(|(path, _)| path.is_empty()) {
        return Err(Fault::bad("需要上传文件和路径"));
    }
    if files.iter().map(|f| f.1.len()).sum::<usize>() > limit as usize {
        return Err(size_error());
    }
    let mut results = vec![];
    // 每个文件独立原子提交。与 SDK 的逐项写入相同，批次没有跨文件事务保证。
    for (path, data) in files {
        let r = c
            .guest(json!({"op":"write","path":path,"data":B64.encode(&data),
            "_fileLink":c.file_link.as_ref().map(|g|&g.id)}))
            .await?;
        // 旧镜像的 write 不返回 entry，已暂停的旧实例恢复后仍能继续用 SDK。
        let entry = if r["entry"].is_null() {
            c.guest(json!({"op":"Stat","path":path,"_fileLink":c.file_link.as_ref().map(|g|&g.id)}))
                .await?["entry"]
                .take()
        } else {
            r["entry"].clone()
        };
        results.push(entry);
    }
    Ok(ok(json!(results)))
}

// 单一字节区间。空文件、逆序区间、负数和多段请求均明确返回 416。
fn range(raw: &str, size: u64) -> Option<(u64, u64)> {
    let (a, b) = raw.strip_prefix("bytes=")?.split_once('-')?;
    let number = |v: &str| {
        v.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| v.parse::<u64>().ok())
            .flatten()
    };
    if a.is_empty() {
        let n = number(b)?.min(size);
        return (n > 0).then_some((size - n, n));
    }
    let first = number(a)?;
    if first >= size {
        return None;
    }
    let last = if b.is_empty() {
        size - 1
    } else {
        number(b)?.min(size - 1)
    };
    if last < first {
        return None;
    }
    Some((first, last - first + 1))
}
fn invalid_range(size: u64) -> Response {
    let mut r = bytes("application/octet-stream", Bytes::new());
    *r.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
    r.headers_mut().insert(
        "content-range",
        HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
    );
    r
}
fn content(data: Vec<u8>, size: u64, offset: Option<u64>, tag: &str) -> Result<Response> {
    let length = data.len() as u64;
    let mut r = bytes("application/octet-stream", data);
    if let Some(start) = offset {
        if length == 0 || start.checked_add(length).is_none_or(|n| n > size) {
            return Err(Fault::worker("客体分段长度不一致"));
        }
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
        r.headers_mut().insert(
            "content-range",
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", start + length - 1)).unwrap(),
        );
    }
    let h = r.headers_mut();
    h.insert("accept-ranges", HeaderValue::from_static("bytes"));
    h.insert(
        "content-disposition",
        HeaderValue::from_static("attachment"),
    );
    if !tag.is_empty() {
        h.insert(
            "etag",
            HeaderValue::from_str(&format!("\"{tag}\""))
                .map_err(|_| Fault::worker("文件版本格式异常"))?,
        );
    }
    Ok(r)
}
async fn download(c: &Call) -> Result<Response> {
    let path = c.q("path");
    let link = c.file_link.as_ref();
    let mut task = json!({"op":"read","path":path,"_fileLink":link.map(|g|&g.id)});
    let mut offset = None;
    if c.headers.contains_key("range") || c.headers.contains_key("if-match") || link.is_some() {
        let info = c
            .guest(json!({"op":"FileInfo","path":path,"_fileLink":link.map(|g|&g.id)}))
            .await?;
        let size = info["size"].as_u64().ok_or_else(Fault::busy)?;
        if link.is_some_and(|g| size > g.max_bytes) {
            return Err(size_error());
        }
        if c.headers.contains_key("if-match")
            && header(&c.headers, "if-match")
                != format!("\"{}\"", info["version"].as_str().ok_or_else(Fault::busy)?)
        {
            return Err(Fault::new(412, "version", "文件版本已变化"));
        }
        task["version"] = info["version"].clone();
        if c.headers.contains_key("range") {
            let Some((first, len)) = range(header(&c.headers, "range"), size)
                .filter(|_| c.headers.get_all("range").iter().count() == 1)
            else {
                return Ok(invalid_range(size));
            };
            if len > MIB {
                return Err(size_error());
            }
            task["offset"] = json!(first);
            task["length"] = json!(len);
            offset = Some(first);
        }
    }
    let expected = task["length"].as_u64();
    let result = c.guest(task).await?;
    let data = decode(&result)?;
    if data.len() as u64 > link.map_or(MIB, |g| g.max_bytes) {
        return Err(size_error());
    }
    if expected
        .or_else(|| result["size"].as_u64())
        .is_some_and(|n| n != data.len() as u64)
    {
        return Err(Fault::worker("文件响应长度与请求不符"));
    }
    content(
        data,
        result["size"].as_u64().unwrap_or(0),
        offset,
        result["version"].as_str().unwrap_or(""),
    )
}
