use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, SecondsFormat, Utc};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

pub type Result<T> = std::result::Result<T, Fault>;
pub const MIB: u64 = 1024 * 1024;
pub const MAX_BODY: usize = 1024 * 1024 + 32768;
pub const MIN_FREE: u64 = 384 * MIB;
pub const CAPTURE_OVERHEAD: u64 = 96 * MIB;
pub const WORKER_IO_SLOTS: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fault {
    pub code: u16,
    pub message: String,
    pub reason: String,
    // 客户端按 reason 和 metric 判断额度层级及受限项目，无需解析中文提示。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
}
impl Fault {
    pub fn new(code: u16, reason: &str, text: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
            message: text.into(),
            metric: None,
        }
    }
    pub fn bad(text: impl Into<String>) -> Self {
        Self::new(400, "invalid", text)
    }
    pub fn conflict(text: impl Into<String>) -> Self {
        Self::new(409, "conflict", text)
    }
    pub fn absent() -> Self {
        Self::new(404, "not_found", "资源不存在或无权访问")
    }
    pub fn denied() -> Self {
        Self::new(403, "forbidden", "无权执行此操作")
    }
    pub fn login() -> Self {
        Self::new(401, "unauthorized", "凭据无效或已过期")
    }
    pub fn capacity() -> Self {
        Self::new(
            503,
            "capacity",
            "当前没有可调度的执行节点，请检查节点容量和状态",
        )
    }
    pub fn quota(key: &str) -> Self {
        Self::limit(key, false)
    }
    pub fn limit(key: &str, team: bool) -> Self {
        let name = match key {
            "sessions" => "沙箱总数",
            "active" => "运行名额",
            "cpuCount" => "运行 CPU",
            "memoryMB" => "运行内存",
            "diskSizeMB" => "工作盘",
            "snapshotMB" => "快照容量",
            "volumeMB" => "持久卷容量",
            "coresPerMinute" => "每分钟新增 vCPU",
            "concurrency" => "并发请求",
            "createConcurrency" => "创建并发",
            "restoreConcurrency" => "连接与恢复并发",
            "commandConcurrency" => "命令与工具并发",
            "watchConcurrency" => "监听并发",
            "snapshotConcurrency" => "快照与分叉并发",
            _ => key,
        };
        let retry = match key {
            "coresPerMinute" => "等待最近一分钟的用量释放",
            "sessions" | "diskSizeMB" => "释放不再使用的沙箱",
            "active" | "cpuCount" | "memoryMB" => "暂停其他沙箱或降低规格",
            _ if key == "concurrency" || key.ends_with("Concurrency") => "等待其他请求结束后重试",
            _ => "释放资源后重试",
        };
        let (level, reason, adjust) = if team {
            ("工作区", "team_quota", "联系所有者调整工作区配额")
        } else {
            ("账号", "quota", "在配额用量中申请调整")
        };
        let message = if key == "reservedActive" {
            "账号剩余运行名额已为其他工作区预留，请等待名额释放或联系所有者调整".into()
        } else {
            format!("{level}{name}配额不足，请{retry}，或{adjust}")
        };
        Self {
            metric: Some(key.into()),
            ..Self::new(429, reason, message)
        }
    }
    pub fn worker(text: impl Into<String>) -> Self {
        Self::new(503, "runtime", text)
    }
    pub fn isolation() -> Self {
        Self::new(
            503,
            "runtime_unavailable",
            "gVisor 隔离运行时不可用，拒绝在宿主机执行",
        )
    }
    pub fn busy() -> Self {
        Self::new(503, "dependency", "依赖服务暂时不可用，请稍后重试")
    }
}
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code, self.message)
    }
}
impl std::error::Error for Fault {}
impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.code).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(self),
        )
            .into_response()
    }
}
impl From<sqlx::Error> for Fault {
    fn from(e: sqlx::Error) -> Self {
        if matches!(e, sqlx::Error::RowNotFound) {
            return Self::absent();
        }
        if let Some(db) = e.as_database_error() {
            if db.is_unique_violation() {
                return Self::conflict("资源名称已存在或操作已提交");
            }
            // 数据库 detail 可能含凭证、用户代码或环境变量，只记录 SQLSTATE。
            tracing::error!(sqlstate=?db.code(),"postgres error");
        } else {
            tracing::error!(kind=?std::mem::discriminant(&e),"storage unavailable");
        }
        Self::busy()
    }
}
impl From<redis::RedisError> for Fault {
    fn from(e: redis::RedisError) -> Self {
        tracing::warn!(kind=?e.kind(),"redis unavailable");
        Self::busy()
    }
}
impl From<std::io::Error> for Fault {
    fn from(e: std::io::Error) -> Self {
        tracing::warn!(kind=?e.kind(),errno=?e.raw_os_error(),"worker io error");
        Self::worker("节点文件或进程操作失败")
    }
}
impl From<serde_json::Error> for Fault {
    fn from(_: serde_json::Error) -> Self {
        Self::bad("请求格式或字段无效")
    }
}
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}
pub fn iso(ts: f64) -> String {
    DateTime::<Utc>::from_timestamp_millis((ts * 1000.) as i64)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}
pub fn random(size: usize) -> String {
    let mut bytes = vec![0u8; size];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
// 快照对外使用 UUID v4，与用户设置的名字、标签和工作区解耦。
pub fn snapshot_id() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let raw = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &raw[..8],
        &raw[8..12],
        &raw[12..16],
        &raw[16..20],
        &raw[20..]
    )
}
pub fn id(prefix: &str) -> String {
    format!("{prefix}-{}", random(10))
}
pub fn digest(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn equal(a: &str, b: &str) -> bool {
    !a.is_empty() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
pub fn safe_id(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|v| v.is_ascii_alphanumeric() || v == b'-' || v == b'_')
}
pub fn name(s: &str) -> Result<&str> {
    if s.is_empty()
        || s.len() > 48
        || !safe_id(s)
        || s.starts_with('-')
        || s.starts_with(|c: char| c.is_ascii_digit())
    {
        return Err(Fault::bad(
            "名称以字母或下划线开头，可含数字、短横线，长度至多 48 位",
        ));
    }
    Ok(s)
}
pub fn label<'a>(body: &'a V, key: &str, max: usize) -> Result<&'a str> {
    let val = body[key].as_str().unwrap_or("").trim();
    if val.is_empty() || val.chars().count() > max || val.chars().any(char::is_control) {
        return Err(Fault::bad(format!("{key} 不能为空，长度至多 {max} 个字符")));
    }
    Ok(val)
}
pub fn public(mut obj: V) -> V {
    if let Some(map) = obj.as_object_mut() {
        map.retain(|k, _| !k.starts_with('_'));
    }
    obj
}
pub fn merge(mut base: V, other: V) -> V {
    if let (Some(dest), V::Object(src)) = (base.as_object_mut(), other) {
        dest.extend(src)
    }
    base
}
pub fn int(v: &V, default: i64, lo: i64, hi: i64) -> Result<i64> {
    let val = if v.is_null() {
        default
    } else {
        v.as_i64().ok_or_else(|| Fault::bad("请输入整数"))?
    };
    if (lo..=hi).contains(&val) {
        Ok(val)
    } else {
        Err(Fault::bad(format!("数值范围为 {lo} 到 {hi}")))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Shape {
    #[serde(rename = "cpuCount")]
    pub cpu: f64,
    #[serde(rename = "memoryMB")]
    pub memory: i64,
    #[serde(rename = "diskSizeMB")]
    pub disk: i64,
}
impl Default for Shape {
    fn default() -> Self {
        Self {
            cpu: 1.,
            memory: 256,
            disk: 64,
        }
    }
}
impl Shape {
    pub fn patch(self, v: &V) -> Result<Self> {
        let cpu = match v.get("cpuCount") {
            Some(x) => x.as_f64().ok_or_else(|| Fault::bad("CPU 规格无效"))?,
            None => self.cpu,
        };
        if !(0.25..=16.).contains(&cpu) || (cpu * 4.).fract() != 0. {
            return Err(Fault::bad("CPU 范围为 0.25 到 16 核，步长 0.25"));
        }
        Ok(Self {
            cpu,
            memory: int(&v["memoryMB"], self.memory, 128, 32768)?,
            disk: int(&v["diskSizeMB"], self.disk, 16, 204800)?,
        })
    }
    pub fn max(self, rhs: Self) -> Self {
        Self {
            cpu: self.cpu.max(rhs.cpu),
            memory: self.memory.max(rhs.memory),
            disk: self.disk.max(rhs.disk),
        }
    }
    pub fn value(self) -> V {
        json!(self)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Autoscaling {
    pub min: Shape,
    pub max: Shape,
}

impl Autoscaling {
    pub fn parse(value: &V, shape: Shape) -> Result<Self> {
        // 上下限必须显式给出，工作盘始终沿用创建规格，避免默认值扩大预留。
        let bounds = |v: &V| {
            if v.as_object().map(|o| o.len()) != Some(2)
                || v["cpuCount"].is_null()
                || v["memoryMB"].is_null()
            {
                return Err(Fault::bad("min 和 max 只接受必填的 cpuCount、memoryMB"));
            }
            shape.patch(v)
        };
        if value.as_object().map(|o| o.len()) != Some(2) {
            return Err(Fault::bad("autoscaling 需要 min 和 max"));
        }
        let min = bounds(&value["min"])?;
        let max = bounds(&value["max"])?;
        if min.max(max) != max || min == max {
            return Err(Fault::bad("自动伸缩上限不能低于下限，至少一项必须可伸缩"));
        }
        Ok(Self { min, max })
    }
}

fn default_shareable() -> bool {
    true
}
fn is_shareable(v: &bool) -> bool {
    *v
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Mount {
    // 后端和并发权限来自控制面锁定的卷记录，客户端无法覆盖。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    #[serde(default = "default_shareable", skip_serializing_if = "is_shareable")]
    pub shareable: bool,
    pub id: String,
    pub path: String,
    #[serde(rename = "subPath", default, skip_serializing_if = "String::is_empty")]
    pub sub_path: String,
    #[serde(rename = "readOnly")]
    pub read_only: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub trial: bool,
    // 仅空白预热期间存在。领取后清除，不能再次回池。
    #[serde(default)]
    pub warm: Option<String>,
    #[serde(default)]
    pub hooks: crate::builds::Hooks,
    // 仅由内置浏览器模板置位，保存快照时继承；用户脚本和元数据不能选择引导身份。
    #[serde(default)]
    pub browser: bool,
    #[serde(default)]
    pub desktop: bool,
    pub shape: Shape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoscaling: Option<Autoscaling>,
    pub template: String,
    pub title: String,
    pub edition: String,
    pub image: String,
    // 只允许引用工作区已发布的签名应用制品；快照和现有会话各自保留该版本。
    #[serde(default)]
    pub artifact: Option<crate::oci::Artifact>,
    pub timeout: u64,
    // 绝对寿命从原始调度算起，暂停和续期不会重置它。0 延用旧版的无限制设置。
    #[serde(default)]
    pub max_life: u64,
    #[serde(default)]
    pub renew_after_call: u64,
    pub idle: u64,
    // 旧配置和快照没有短空闲阈值。零值沿用直接深停，不能让升级改变既有实例的状态机。
    #[serde(default)]
    pub light_idle: u64,
    pub retention: u64,
    pub auto_pause: bool,
    pub auto_wake: bool,
    #[serde(default)]
    pub protect_background: bool,
    pub meta: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    // 非特权成员自行设置的变量只在同一授权下可用。模板、命名密文和旧配置默认收紧。
    #[serde(default)]
    pub env_owner: String,
    // 空值兼容既有协作会话。独占主体随快照和分叉继承，不能通过更新标签改写。
    #[serde(default)]
    pub exclusive: String,
    pub mounts: Vec<Mount>,
    #[serde(default)]
    pub keep_workspace: bool,
    pub start: String,
    pub ready: String,
    pub source: Option<String>,
    pub network: V,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub pool: Option<String>,
}
impl Config {
    // 预留列用于准入，账单和实例详情始终读取实际生效的 shape。
    pub fn reserved_shape(&self) -> Shape {
        self.autoscaling
            .map_or(self.shape, |a| a.max.max(self.shape))
    }

    pub fn set_idle(&mut self, policy: &V) -> Result<()> {
        // 更新和快照继承都先合并两个阈值，避免只改长阈值后留下无法触发的浅停。
        self.idle = int(&policy["idleSeconds"], self.idle as i64, 1, 604800)? as u64;
        self.light_idle = int(
            &policy["lightSleepAfterSeconds"],
            self.light_idle as i64,
            0,
            604799,
        )? as u64;
        if self.light_idle >= self.idle {
            return Err(Fault::bad("lightSleepAfterSeconds 必须小于 idleSeconds"));
        }
        Ok(())
    }
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    #[serde(flatten)]
    pub shape: Shape,
    pub memory_bytes: u64,
    #[serde(default)]
    pub memory_cache: u64,
    pub disk_bytes: u64,
    pub cpu_usec: u64,
    pub oom: u64,
    pub pids: u64,
    #[serde(default)]
    pub pids_limit: u64,
    pub throttled_usec: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub account: String,
    pub team: String,
    pub node: String,
    pub state: String,
    pub cfg: Config,
    pub revision: i64,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<crate::recovery::Point>,
    #[serde(default)]
    pub generation_floor: u64,
    #[serde(default)]
    pub startup: V,
    #[serde(default, skip_serializing_if = "V::is_null")]
    pub branch_point: V,
    #[serde(default)]
    pub next_periodic: f64,
    #[serde(default)]
    pub periodic_errors: u8,
    pub created: f64,
    pub changed: f64,
    pub last: f64,
    pub deadline: f64,
    pub expires: f64,
    pub metered: f64,
    pub elapsed: f64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "V::is_null")]
    pub checkpoint_hashes: V,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_gc: Option<u64>,
    // 只盘暂停只能由调用方明确请求，旧会话保持完整恢复语义。
    #[serde(default)]
    pub disk_paused: bool,
    // 浅休眠冻结的是执行进程，节点资源、租约和计算计量仍按 running 保留。
    #[serde(default)]
    pub light_sleep: bool,
    pub calls: u64,
    #[serde(default)]
    pub invocation: Option<String>,
    pub inflight: bool,
    pub captured: Option<Stats>,
    pub resizing: Option<Shape>,
    #[serde(default)]
    pub last_resize: Option<crate::resize::Record>,
}
impl Session {
    pub fn new(user: &User, node: String, cfg: Config) -> Self {
        let t = now();
        Self {
            id: id("rl"),
            account: user.account.clone(),
            team: user.team.clone(),
            node,
            state: "starting".into(),
            cfg,
            revision: 0,
            generation: 0,
            points: Vec::new(),
            generation_floor: 0,
            startup: V::Null,
            branch_point: V::Null,
            next_periodic: 0.,
            periodic_errors: 0,
            created: t,
            changed: t,
            last: t,
            deadline: 0.,
            expires: 0.,
            metered: 0.,
            elapsed: 0.,
            size: 0,
            checkpoint_hashes: V::Null,
            checkpoint_gc: None,
            disk_paused: false,
            light_sleep: false,
            calls: 0,
            invocation: None,
            inflight: false,
            captured: None,
            resizing: None,
            last_resize: None,
        }
    }
    pub fn life_limit(&self) -> Option<f64> {
        (self.cfg.max_life > 0).then_some(self.created + self.cfg.max_life as f64)
    }
    pub fn lifetime_ended(&self) -> bool {
        self.life_limit().is_some_and(|end| now() >= end)
    }
    pub fn active(&self) -> bool {
        !matches!(&*self.state, "paused" | "failed" | "deleted")
    }
    pub fn seconds(&self) -> f64 {
        self.elapsed
            + if self.metered > 0. {
                (now() - self.metered).max(0.)
            } else {
                0.
            }
    }
    pub fn reservation(&self) -> Shape {
        // 回滚意图指向旧规格时，实际限制可能尚未恢复，必须等回读成功再释放差额。
        let mut held = self
            .cfg
            .reserved_shape()
            .max(self.resizing.unwrap_or(self.cfg.shape));
        if self.state == "resizing"
            && let Some(change) = &self.last_resize
        {
            held = held.max(change.target);
        }
        held
    }
    // 自动变配是内部过渡态。SDK 读取保留最后已生效规格，控制台仍能看到目标和真实状态。
    pub fn sdk_detail(&self) -> V {
        let mut view = self.detail(false);
        if self.state == "resizing" && self.cfg.autoscaling.is_some() {
            view["state"] = json!("running");
        }
        view
    }
    pub fn detail(&self, admin: bool) -> V {
        let c = &self.cfg;
        let mut result = merge(
            c.shape.value(),
            json!({
                "sandboxID":self.id,"templateID":c.template,"templateName":c.title,"clientID":self.team,
                "browser":c.browser,"visibility":if c.exclusive.is_empty(){"workspace"}else{"private"},
                "edition":c.edition,"envdVersion":"0.5.7","startedAt":iso(self.created),"endAt":iso(self.deadline),
                "state":self.state,"created":self.created,"generation":self.generation,"revision":self.revision,
                "expiresAt":(self.expires>0.).then(||iso(self.expires)),"deadline":self.deadline,
                "last":self.last,"changed":self.changed,"snapshotBytes":self.size,"computeSeconds":self.seconds(),
                "calls":self.calls,"sourceSnapshot":c.source,"allowInternetAccess":c.network["allowInternetAccess"]==true,
                "timeout":c.timeout,"protectBackground":c.protect_background,"idleSeconds":c.idle,"pausedRetentionSeconds":c.retention,
                "lightSleepAfterSeconds":c.light_idle,
                "lifecycle":{"onTimeout":if c.auto_pause{"pause"}else{"kill"},"autoResume":c.auto_wake,
                    "maxLifetimeSeconds":c.max_life,"releaseAt":self.life_limit().map(iso),
                    "renewOnActivitySeconds":c.renew_after_call,
                    "lightSleepAt":(c.auto_pause && self.state=="running" && !self.light_sleep && c.light_idle>0).then(||iso(self.last+c.light_idle as f64)),
                    "idleAt":(c.auto_pause && self.state=="running").then(||iso(self.last+c.idle as f64))},
                "startup":self.startup,"imageDigest":c.image,"artifactDigest":c.artifact.as_ref().map(|a| a.digest()),"prewarming":c.warm.is_some(),
                "trial":c.trial,"build":c.build,"pool":c.pool,"inflight":self.inflight,"target":self.resizing,
                "desired":self.resizing.unwrap_or(c.shape),"lastResize":self.last_resize
            }),
        );
        if let Some(policy) = c.autoscaling {
            let bounds = |s: Shape| json!({"cpuCount":s.cpu,"memoryMB":s.memory});
            result["autoscaling"] = json!({"min":bounds(policy.min),"max":bounds(policy.max)});
        }
        if !c.hooks.periodic.is_empty() {
            result["periodic"] = json!({"intervalSeconds":c.hooks.interval,"nextAt":(self.next_periodic>0.).then_some(self.next_periodic),"failures":self.periodic_errors});
        }
        if self.state == "paused" {
            result["pauseMode"] = json!(if self.disk_paused {
                "filesystem"
            } else {
                "full"
            });
            if self.disk_paused {
                result["lifecycle"]["autoResume"] = json!(false);
            }
        } else if self.state == "running" && self.light_sleep {
            result["sleepMode"] = json!("light");
        }
        if c.desktop {
            result["desktop"] = json!(true);
        }
        if admin {
            result["node"] = json!(self.node);
            result["account"] = json!(self.account);
        } else {
            result["metadata"] = json!(c.meta);
            result["network"] = crate::outbound::public(&c.network);
            result["volumeMounts"] = json!(c.mounts);
            result["keepWorkspace"] = json!(c.keep_workspace);
            result["envNames"] = json!(c.env.keys().collect::<Vec<_>>());
        }
        result
    }
}

#[derive(Default, Clone, Serialize, Deserialize, Debug)]
pub struct User {
    pub account: String,
    pub team: String,
    pub actor: String,
    pub role: String,
    pub epoch: i32,
    pub region: String,
    #[serde(skip)]
    pub api_digest: Option<String>,
    // 仅从当前工作区密钥记录加载，绝不从浏览器会话或请求参数恢复。
    #[serde(skip)]
    pub key_scope: Option<crate::key_scope::Scope>,
    #[serde(skip)]
    pub use_secrets: bool,
    #[serde(skip)]
    pub mcp_tools: Option<Vec<String>>,
    // 以下仅用于一次鉴权后的请求，每次从数据库重算当前工作区权限，不长期缓存成员身份。
    #[serde(skip)]
    pub principal: String,
    // 被邀请成员的个人账号和工作区所属账号可分别撤权，委托授权须同时绑定两者。
    #[serde(skip)]
    pub principal_epoch: i32,
    #[serde(skip)]
    pub grant: String,
    #[serde(skip)]
    pub access: String,
    #[serde(skip)]
    pub session_id: String,
}
impl User {
    pub fn secret_access(&self) -> bool {
        self.access == "owner" || self.admin() || self.use_secrets
    }
    pub fn env_id(&self) -> &str {
        // 同一 Key 轮换和同一成员角色变化不改变资产归属。撤回后重新邀请具有新的成员 ID。
        if self.api_digest.is_some() {
            return &self.actor;
        }
        self.grant
            .rsplit_once('-')
            .map(|(id, _)| id)
            .unwrap_or(&self.actor)
    }
    // 浏览器会话可重新登录。成员绑定本次邀请，Key 绑定逻辑 ID，避免按邮箱重新邀请取回旧实例。
    pub fn subject(&self) -> String {
        if self.access == "owner" {
            format!("account:{}", self.account)
        } else if self.api_digest.is_none() && !self.grant.is_empty() {
            format!("membership:{}", self.env_id())
        } else {
            format!("key:{}", self.actor)
        }
    }
    pub fn visible(&self, exclusive: &str) -> bool {
        exclusive.is_empty() || exclusive == self.subject()
    }
    pub fn check_env(&self, cfg: &Config) -> Result<()> {
        // 密文权限与会话权限正交。对其他主体隐藏资源存在性，包括拥有密文权限的 Key。
        if !self.visible(&cfg.exclusive) {
            return Err(Fault::absent());
        }
        if !cfg.env.is_empty()
            && !self.secret_access()
            && (cfg.env_owner.is_empty() || cfg.env_owner != self.env_id())
        {
            return Err(Fault::new(
                403,
                "secrets",
                "该实例包含受保护的环境变量，需要密文使用权限",
            ));
        }
        Ok(())
    }
    pub fn owner(&self) -> bool {
        self.role == "tenant" && self.access == "owner"
    }
    pub fn admin(&self) -> bool {
        matches!(&*self.role, "admin" | "ops" | "viewer" | "reviewer")
    }
    pub fn operator(&self) -> Result<()> {
        if matches!(&*self.role, "admin" | "ops") {
            Ok(())
        } else {
            Err(Fault::denied())
        }
    }
    pub fn reviewer(&self) -> Result<()> {
        if matches!(&*self.role, "admin" | "reviewer") {
            Ok(())
        } else {
            Err(Fault::denied())
        }
    }
    pub fn root(&self) -> Result<()> {
        if self.role == "admin" {
            Ok(())
        } else {
            Err(Fault::denied())
        }
    }
}
