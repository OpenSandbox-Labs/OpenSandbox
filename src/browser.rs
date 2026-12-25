//! 浏览器只接受受限动作。Worker 持有实例锁时裁决控制权，避免两个 API 并发检查后都发送输入。
mod layout;
use crate::{
    auth::header,
    gateway::Call,
    model::*,
    worker::{Job, Worker},
};
use redis::AsyncCommands;
use serde_json::{Value as V, json};

// UID 1001 只有工作目录的穿越权限和 downloads 的组写权限。HTTP 服务只展示 public，默认无外部入口。
const START: &str = "mkdir -p public downloads && chmod 0710 . && chmod 0770 downloads && exec /bin/busybox httpd -f -p 127.0.0.1:8000 -h public";

pub fn template() -> Option<V> {
    // 发行包在安装时核验浏览器，Compose API 无需访问 Worker 的文件系统。
    if std::env::var("OPENSANDBOX_PREBUILT").as_deref() != Ok("1") {
        let cache = crate::store::home().join(".cache");
        let image = std::fs::read_to_string(cache.join("image")).ok()?;
        let id = image.trim();
        if !safe_id(id)
            || !cache
                .join("images")
                .join(id)
                .join("opt/browser/chrome-headless-shell")
                .is_file()
        {
            return None;
        }
    }
    Some(
        json!({"id":"browser","name":"browser","title":"Chromium 浏览器","group":"Web",
        "description":"8000 端口托管 public 目录，下载保存到 downloads",
        "builtIn":true,"status":"ready","image":"opensandbox:python-node","startCommand":START,
        "readyCommand":"test -x /opt/browser/chrome-headless-shell && test -d downloads",
        "cpuCount":1,"memoryMB":768,"diskSizeMB":128,"volumeMounts":[],
        "network":{"allowPublicTraffic":false,"allowedPorts":[]}}),
    )
}

// 重建 RPC 参数，调用者不能覆盖 op、超时或任何执行身份、租约和共享状态。
fn task(b: &V) -> Result<V> {
    let action = label(b, "action", 20)?;
    let fields = match action {
        "start" | "viewport" => {
            json!({"width":int(&b["width"],1024,320,1440)?,"height":int(&b["height"],720,240,960)?})
        }
        "layout" if b["enabled"].is_boolean() => {
            json!({"enabled":b["enabled"],"ttl":int(&b["ttl"],900,1,900)?})
        }
        "clearProfile" if b["pid"].is_u64() => json!({"pid":b["pid"]}),
        "newPage" | "frames" | "clearFrames" | "sample" => json!({}),
        "navigate" => {
            let url =
                url::Url::parse(label(b, "url", 4096)?).map_err(|_| Fault::bad("地址无效"))?;
            if url.scheme() != "http"
                || !matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(Fault::new(
                    403,
                    "browser_origin",
                    "仅允许沙箱内的 HTTP 回环地址",
                ));
            }
            json!({"url":url.as_str()})
        }
        "fill" | "type" => {
            let text = b["text"]
                .as_str()
                .filter(|s| s.len() <= 16384)
                .ok_or_else(|| Fault::bad("输入文本最多 16 KiB"))?;
            if action == "fill" {
                json!({"selector":label(b,"selector",1024)?,"text":text})
            } else {
                json!({"text":text})
            }
        }
        "click" if b.get("selector").is_some() => json!({"selector":label(b,"selector",1024)?}),
        "click" | "scroll" => {
            if !b["x"].is_u64() || !b["y"].is_u64() {
                return Err(Fault::bad("请输入坐标"));
            }
            json!({"x":int(&b["x"],0,0,1439)?,"y":int(&b["y"],0,0,959)?,
                "delta":int(&b["delta"],360,-4000,4000)?})
        }
        "key" => {
            let code = match b["key"].as_str() {
                Some("Enter") => 13,
                Some("Backspace") => 8,
                Some("Tab") => 9,
                Some("Escape") => 27,
                Some("ArrowDown") => 40,
                Some("ArrowUp") => 38,
                Some("ArrowLeft") => 37,
                Some("ArrowRight") => 39,
                _ => return Err(Fault::bad("不支持该按键")),
            };
            json!({"key":b["key"],"keyCode":code})
        }
        "dialog" if b["accept"].is_boolean() => json!({"accept":b["accept"]}),
        "record" if b["enabled"].is_boolean() => json!({"enabled":b["enabled"]}),
        "takeover" => json!({"ttl":int(&b["ttl"],120,1,300)?}),
        "share" => json!({"ttl":int(&b["ttl"],300,0,900)?}),
        "release" | "erase" | "screen" | "events" | "stop" => json!({}),
        _ => return Err(Fault::bad("不支持的浏览器动作或参数")),
    };
    Ok(merge(
        json!({"op":"browser","action":action,"seconds":12}),
        fields,
    ))
}

pub async fn dispatch(c: &Call, sid: &str) -> Result<V> {
    if sid.is_empty() || sid != c.sid || !matches!(c.user.role.as_str(), "tenant" | "api") {
        return Err(Fault::denied());
    }
    let b = match c.method.as_str() {
        "GET" => json!({"action": if c.q("view")=="events" { "events" } else {"screen"}}),
        "POST" => c.body()?,
        _ => return Err(Fault::absent()),
    };
    let req = task(&b)?;
    let viewer = c.user.access == "viewer";
    if viewer && (c.method != "GET" || req["action"] != "screen") {
        return Err(Fault::denied());
    }
    if matches!(
        req["action"].as_str(),
        Some("share" | "layout" | "sample" | "frames" | "clearFrames" | "clearProfile" | "newPage")
    ) && !c.user.owner()
    {
        return Err(Fault::denied());
    }
    if matches!(req["action"].as_str(), Some("takeover" | "release"))
        && c.user.session_id.is_empty()
    {
        return Err(Fault::denied());
    }
    let token = header(&c.headers, "x-browser-control");
    let session = digest(format!("{}:{}", c.user.session_id, c.user.grant));
    c.job(
        sid,
        "browser",
        json!({"task":req,"viewer":viewer,"owner":c.user.owner(),"session":session,
        "console":!c.user.session_id.is_empty(),"token":token}),
    )
    .route(&c.st)
    .await
}

impl Worker {
    pub(crate) async fn browser_open(&self, s: &Session) -> Result<bool> {
        let sid = s.id.clone();
        let status = Self::guest_result(
            self.io(move |e| e.rpc(&sid, &json!({"op":"browser","action":"status"})))
                .await?,
        )?;
        status["running"]
            .as_bool()
            .ok_or_else(|| Fault::worker("无法确认浏览器状态"))
    }

    pub async fn browser(&self, s: &mut Session, j: &Job) -> Result<V> {
        let a = &j.args;
        let req = &a["task"];
        let action = req["action"].as_str().unwrap_or("");
        if !s.cfg.browser {
            return Err(Fault::conflict("请使用 Chromium 浏览器模板"));
        }
        if action == "start" && s.cfg.shape.memory < 512 {
            return Err(Fault::conflict("请先将内存扩至 512 MiB 或以上"));
        }
        let lease = self.st.key(&format!("browser:control:{}", s.id));
        let share = self.st.key(&format!("browser:view:{}", s.id));
        let mut rc = self.st.redis.clone();
        let held: Option<String> = rc.get(&lease).await?;
        let proof = |token: &str| digest(format!("{}:{token}", a["session"]));
        let token = a["token"].as_str().unwrap_or("");
        let mine = held.as_ref().is_some_and(|key| equal(key, &proof(token)));
        let session = a["session"].as_str().unwrap_or("");
        let owner_control = mine && a["owner"] == true;
        if matches!(action, "screen" | "events") {
            if s.state != "running" || s.light_sleep || s.inflight {
                return Err(Fault::conflict("请先恢复实例"));
            }
            let shared: bool = rc.exists(&share).await?;
            if a["viewer"] == true && (!shared || !s.cfg.env.is_empty()) {
                return Err(Fault::denied());
            }
            // 画面轮询逐帧鉴权，不唤醒实例，不刷新空闲时钟，不暴露网页地址或资料。
            let id = s.id.clone();
            let body = req.clone();
            let mut result = Self::guest_result(self.io(move |e| e.rpc(&id, &body)).await?)?;
            if a["viewer"] == true
                && let Some(value) = result.as_object_mut()
            {
                value.remove("dialogMessage");
            }
            result["controlled"] = json!(held.is_some());
            result["mine"] = json!(mine);
            result["shared"] = json!(shared);
            if owner_control
                && action == "screen"
                && let Some(layout) = self.layout(&s.id, session).await?
            {
                result["layout"] = layout.status(&proof(token));
            }
            return Ok(result);
        }
        // 空间所有者随时可以停止只读共享，不必抢占其他会话正在使用的控制权。
        if action == "share" && req["ttl"] == 0 {
            rc.del::<_, ()>(&share).await?;
            return Ok(json!({"shared":false}));
        }
        if action == "takeover" {
            if s.state != "running" || s.light_sleep || held.is_some() {
                return Err(Fault::conflict("实例未运行或已被接管"));
            }
            if !self.browser_open(s).await? {
                return Err(Fault::conflict("请先启动浏览器"));
            }
            let value = random(32);
            let ttl = req["ttl"].as_u64().unwrap();
            rc.set_ex::<_, _, ()>(&lease, proof(&value), ttl).await?;
            return Ok(json!({"control":value,"expiresIn":ttl}));
        }
        if !token.is_empty() && !mine {
            return Err(Fault::new(
                403,
                "browser_control",
                "控制权已过期或不属于当前会话",
            ));
        }
        if held.is_some() && !mine {
            return Err(Fault::new(409, "browser_control", "浏览器已被人工接管"));
        }
        if !mine
            && (matches!(action, "release" | "share")
                || (a["console"] == true && action != "start"))
        {
            return Err(Fault::new(403, "browser_control", "请先接管浏览器"));
        }
        if action == "release" {
            rc.del::<_, ()>(&lease).await?;
            return Ok(json!({"controlled":false}));
        }
        if action == "share" {
            let ttl = req["ttl"].as_u64().unwrap();
            if !s.cfg.env.is_empty() {
                return Err(Fault::denied());
            }
            rc.set_ex::<_, _, ()>(&share, 1, ttl).await?;
            return Ok(json!({"shared":true}));
        }
        if matches!(action, "layout" | "frames" | "clearFrames" | "sample") {
            if !owner_control {
                return Err(Fault::denied());
            }
            if action != "clearFrames" && (s.state != "running" || s.light_sleep || s.inflight) {
                return Err(Fault::conflict("请先恢复实例"));
            }
            return self.layout_action(&s.id, session, &proof(token), req).await;
        }
        let result = self.call(s, req, &j.rid).await.map_err(|e| {
            if e.reason != "guest" {
                return e;
            }
            match e.code {
                404 => Fault::new(404, "browser_target", "网页或页面元素不可用"),
                409 if action == "clearProfile" => Fault::conflict("浏览器已更换，请刷新后重试"),
                409 => Fault::conflict("请检查浏览器状态或先处理网页弹窗"),
                502 => Fault::new(502, "browser_unavailable", "浏览器连接中断，请重新启动"),
                _ => e,
            }
        })?;
        // 新浏览器不延续上一次显式共享的只读授权。
        if matches!(action, "start" | "stop") {
            self.clear_browser_state(&s.id).await?;
        } else if action == "clearProfile" {
            rc.del::<_, ()>(&[share, self.layout_key(&s.id)]).await?;
        } else if owner_control
            && matches!(
                action,
                "navigate"
                    | "viewport"
                    | "click"
                    | "fill"
                    | "type"
                    | "scroll"
                    | "key"
                    | "dialog"
                    | "newPage"
            )
        {
            self.after_action(&s.id, session, &proof(token), action)
                .await;
        }
        Ok(result)
    }
}
