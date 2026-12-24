//! 仅开放当前本机控制面。屏幕属于租户资源，截图和所有输入都要经过实例权限检查。
use crate::{
    auth::header,
    gateway::{Call, ok},
    model::*,
    store::{Store, home},
};
use axum::{http::uri::Authority, response::Response};
use serde_json::{Value as V, json};
use std::fs;

pub fn image_for(base: &str) -> Option<String> {
    // 镜像随基镜像换代，不能让旧桌面里的 guest 处理新运行时请求。已创建实例沿用原摘要。
    let cache = home().join(".cache");
    let image = fs::read_to_string(cache.join("desktop").join(base.trim())).ok()?;
    let image = image.trim();
    if image.len() != 64
        || !image.bytes().all(|b| b.is_ascii_hexdigit())
        || (!crate::builds::image::remote()
            && !cache
                .join("images")
                .join(image)
                .join("usr/bin/opensandbox-desktop")
                .is_file())
    {
        return None;
    }
    Some(image.to_owned())
}

pub fn template() -> Option<V> {
    // 对象存储模式下先保留内置名称，实际展示和创建时再从授权资源池解析摘要。
    let image = if crate::builds::image::remote() {
        String::new()
    } else {
        let base = fs::read_to_string(home().join(".cache/image")).ok()?;
        image_for(base.trim())?
    };
    Some(merge(
        Shape::default().value(),
        json!({
            "id":"desktop","name":"desktop","title":"Linux Desktop","group":"Desktop",
            "description":"X11 桌面、NEdit 文本编辑器与项目终端",
            "builtIn":true,"status":"ready","image":"opensandbox:desktop","_image":image,
            "startCommand":"exec /usr/bin/opensandbox-desktop",
            "readyCommand":"DISPLAY=:9 xdotool getdisplaygeometry",
            "volumeMounts":[],"network":{"allowPublicTraffic":false,"allowedPorts":[]}
        }),
    ))
}

// 无状态 API 无需挂载 Worker 目录。只接受当前在线且本账号可用的节点上报的桌面版本。
pub async fn discover(st: &Store, u: &User) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT n.health->>'desktopImage' FROM nodes n JOIN pools p ON n.pool=p.id
        WHERE n.heartbeat>$1 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
        AND n.mode='ready' AND p.mode='ready' AND (p.accounts='[]'::jsonb OR p.accounts ? $2)
        AND n.health->>'desktopImage' ~ '^[a-f0-9]{64}$'
        ORDER BY n.id LIMIT 1",
    )
    .bind(now() - 15.)
    .bind(&u.account)
    .fetch_optional(&st.db)
    .await?)
}

fn action(b: &V) -> Result<V> {
    let mut args = json!({"op":"desktop","action":b["action"]});
    match b["action"].as_str() {
        Some("open") => {
            let path = b["path"].as_str().ok_or_else(|| Fault::bad("请选择文件"))?;
            if !path.starts_with("/home/user/")
                || path.split('/').any(|s| s == "..")
                || path.chars().any(char::is_control)
            {
                return Err(Fault::denied());
            }
            args["path"] = json!(path);
        }
        Some("click") => {
            args["x"] = json!(int(&b["x"], -1, 0, 959)?);
            args["y"] = json!(int(&b["y"], -1, 0, 599)?);
        }
        Some("focus") => args["window"] = json!(int(&b["window"], -1, 1, u32::MAX as i64)?),
        Some("type") => {
            let text = b["text"].as_str().unwrap_or_default();
            if text.is_empty() || text.len() > 256 || !text.bytes().all(|b| (32..=126).contains(&b))
            {
                return Err(Fault::bad(
                    "桌面键入支持 1 至 256 个可打印 ASCII 字符；中文请在 IDE 中编辑",
                ));
            }
            args["text"] = json!(text);
        }
        Some("key")
            if matches!(
                b["key"].as_str(),
                Some(
                    "ctrl+s"
                        | "ctrl+a"
                        | "ctrl+z"
                        | "ctrl+w"
                        | "ctrl+Home"
                        | "ctrl+End"
                        | "Home"
                        | "End"
                        | "Return"
                        | "BackSpace"
                        | "Delete"
                        | "Escape"
                        | "Tab"
                        | "Left"
                        | "Right"
                        | "Up"
                        | "Down"
                        | "Page_Up"
                        | "Page_Down"
                )
            ) =>
        {
            args["key"] = b["key"].clone()
        }
        _ => return Err(Fault::bad("未知桌面动作或按键")),
    }
    Ok(args)
}

pub async fn dispatch(c: &Call, sid: &str) -> Result<Response> {
    // 禁止经自定义域名、数据面、反向代理或非回环地址转发桌面控制请求。
    let local = header(&c.headers, "host")
        .parse::<Authority>()
        .is_ok_and(|a| matches!(a.host(), "localhost" | "127.0.0.1" | "[::1]"));
    if !local
        || !c.ip.is_loopback()
        || c.api_host.is_some()
        || sid != c.sid
        || !matches!(c.user.role.as_str(), "tenant" | "api")
        || [
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-real-ip",
        ]
        .iter()
        .any(|h| c.headers.contains_key(*h))
    {
        return Err(Fault::denied());
    }
    let s = c.st.get(&c.user.team, sid).await?;
    c.user.check_env(&s.cfg)?;
    if !s.cfg.desktop {
        return Err(Fault::conflict("该实例没有 Linux 桌面"));
    }
    // 只读成员仅能看固定截图，请求正文和查询参数都不能注入控制指令。
    let (op, req) = match c.method.as_str() {
        "GET" if c.raw.is_empty() && c.query.is_empty() => {
            ("observe", json!({"op":"desktop","action":"screen"}))
        }
        "POST" if c.user.access != "viewer" => ("call", action(&c.body()?)?),
        _ => return Err(Fault::denied()),
    };
    Ok(ok(c.job(sid, op, req).route(&c.st).await?))
}
