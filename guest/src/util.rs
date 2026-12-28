use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{json, Value};

pub fn error(name: &str, message: &str) -> Value {
    json!({"type":"error","name":name,"value":message,"traceback":format!("{name}: {message}")})
}

pub const OUTPUT: usize = 64 * 1024;
pub const FILE: usize = 1024 * 1024;

pub fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn unb64(text: &str) -> Result<Vec<u8>, i32> {
    // 协议错误统一映射为 400，避免把上游输入问题伪装成权限问题。
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| 400)
}

pub fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

pub fn tail_chars(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(limit)).collect()
}

pub fn str_field<'a>(req: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    req.get(key).and_then(serde_json::Value::as_str)
}

pub fn u64_field(req: &serde_json::Value, key: &str) -> Option<u64> {
    req.get(key).and_then(serde_json::Value::as_u64)
}

pub fn i64_field(req: &serde_json::Value, key: &str) -> Option<i64> {
    req.get(key).and_then(serde_json::Value::as_i64)
}

pub fn f64_field(req: &serde_json::Value, key: &str) -> Option<f64> {
    req.get(key).and_then(serde_json::Value::as_f64)
}

pub fn valid_context_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.'))
}
