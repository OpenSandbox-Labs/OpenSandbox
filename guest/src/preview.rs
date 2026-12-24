use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{json, Value};

use crate::util::{b64, f64_field, str_field, u64_field, FILE};

const HEADER_LIMIT: usize = 64 * 1024;
const RESPONSE_LIMIT: usize = FILE + HEADER_LIMIT;

fn find_headers(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|window| window == b"\r\n\r\n")
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, i32> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or(502)?;
        let size_text = std::str::from_utf8(&data[..line_end]).map_err(|_| 502)?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| 502)?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err(502);
        }
        out.extend_from_slice(&data[..size]);
        if &data[size..size + 2] != b"\r\n" {
            return Err(502);
        }
        data = &data[size + 2..];
        if out.len() > FILE {
            return Err(413);
        }
    }
    Ok(out)
}

pub fn preview(req: &Value) -> Value {
    let port = match u64_field(req, "port") {
        Some(port) if (1..=65535).contains(&port) => port as u16,
        _ => return json!({"error": 400}),
    };
    let path = str_field(req, "path").unwrap_or("/");
    if !path.starts_with('/')
        || path.len() > 4096
        || path.bytes().any(|ch| ch <= 0x20 || ch == 0x7f)
    {
        return json!({"error": 400});
    }
    let seconds = f64_field(req, "seconds").unwrap_or(5.0);
    if !(0.0 < seconds && seconds <= 30.0) {
        return json!({"error": 400});
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = match TcpStream::connect_timeout(&address, Duration::from_secs_f64(seconds)) {
        Ok(stream) => stream,
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => return json!({"error": 504}),
        Err(_) => return json!({"error": 502}),
    };
    let timeout = Duration::from_secs_f64(seconds);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: */*\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return json!({"error": 502});
    }

    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut header_end = None;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                data.extend_from_slice(&chunk[..count]);
                if data.len() > RESPONSE_LIMIT {
                    return json!({"error": 413});
                }
                if header_end.is_none() {
                    header_end = find_headers(&data);
                    if let Some(end) = header_end {
                        let headers = String::from_utf8_lossy(&data[..end]);
                        content_length = header_value(&headers, "content-length")
                            .and_then(|value| value.parse::<usize>().ok());
                        chunked = header_value(&headers, "transfer-encoding")
                            .map(|value| value.to_ascii_lowercase().contains("chunked"))
                            .unwrap_or(false);
                    }
                }
                if let Some(end) = header_end {
                    if let Some(length) = content_length {
                        if data.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if header_end.is_none() {
                    return json!({"error": 504});
                }
                break;
            }
            Err(_) => {
                if header_end.is_none() {
                    return json!({"error": 502});
                }
                break;
            }
        }
    }

    let end = match header_end.or_else(|| find_headers(&data)) {
        Some(end) => end,
        None => return json!({"error": 502}),
    };
    if end > HEADER_LIMIT {
        return json!({"error": 413});
    }
    let headers = String::from_utf8_lossy(&data[..end]);
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok());
    let status = match status {
        Some(status) if (100..=599).contains(&status) => status,
        _ => return json!({"error": 502}),
    };
    let content_length = content_length
        .or_else(|| header_value(&headers, "content-length").and_then(|value| value.parse().ok()));
    let chunked = chunked
        || header_value(&headers, "transfer-encoding")
            .map(|value| value.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false);
    let content_type = header_value(&headers, "content-type")
        .unwrap_or("application/octet-stream")
        .to_string();
    let mut body = data[end + 4..].to_vec();
    if chunked {
        body = match dechunk(&body) {
            Ok(body) => body,
            Err(code) => return json!({"error": code}),
        };
    } else if let Some(length) = content_length {
        if body.len() < length {
            return json!({"error": 502});
        }
        body.truncate(length);
    }
    if body.len() > FILE {
        return json!({"error": 413});
    }
    json!({
        "status": status,
        "contentType": content_type,
        "data": b64(&body),
    })
}
