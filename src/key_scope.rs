//! 服务密钥只收窄现有权限。缺省策略保留旧密钥行为，显式策略未列出的入口一律拒绝。
use crate::{catalog, gateway::Call, model::*, store::Tx};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Execute,
    Files,
    Lifecycle,
    Snapshots,
    Preview,
    Egress,
}
use Action::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    actions: BTreeSet<Action>,
    #[serde(rename = "sandboxID", skip_serializing_if = "Option::is_none")]
    sandbox: Option<String>,
    #[serde(rename = "templateID", skip_serializing_if = "Option::is_none")]
    template: Option<String>,
    #[serde(
        rename = "previewPorts",
        default,
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    ports: BTreeSet<u16>,
}

// 临时密钥仅绑定当前运行中的单个实例，不能续期、转授、轮换或借用另一主体的密文。
pub fn debug(c: &Call, sid: &str) -> Result<V> {
    if !c.user.owner() || c.sid != sid {
        return Err(Fault::denied());
    }
    let b = c.body()?;
    if b.as_object().unwrap().keys().any(|k| k != "seconds") {
        return Err(Fault::bad("调试凭据只接受有效秒数"));
    }
    let seconds = int(&b["seconds"], 900, 1, 3600)?;
    Ok(json!({
        "description":format!("临时调试 · {sid}"),
        "policy":{"actions":["read","execute","files"],"sandboxID":sid},
        "expiresAt": now()+seconds as f64
    }))
}

pub async fn save(tx: &mut Tx<'_>, u: &User, key: &mut V, body: &V) -> Result<()> {
    if (key.get("policy").is_some() || body.get("policy").is_some())
        && (key["allowSecrets"] == true
            || key.get("mcpTools").is_some()
            || body.get("mcpTools").is_some())
    {
        return Err(Fault::bad("受限密钥不能同时授权工作区密文或 MCP 工具"));
    }
    let Some(input) = body.get("policy") else {
        return Ok(());
    };
    // 不把空值解释成“任意资源”，避免调用方丢失目标 ID 时把授权扩大到整个工作区。
    if ["sandboxID", "templateID"].iter().any(|field| {
        input
            .get(*field)
            .is_some_and(|v| !v.as_str().is_some_and(safe_id))
    }) {
        return Err(Fault::bad("请指定有效的资源 ID"));
    }
    let scope: Scope = serde_json::from_value(input.clone())
        .map_err(|_| Fault::bad("请检查密钥权限和资源范围"))?;
    if scope.actions.is_empty() || (scope.sandbox.is_some() && scope.template.is_some()) {
        return Err(Fault::bad("请选择至少一项权限和一个资源范围"));
    }
    if scope.actions.contains(&Preview) == scope.ports.is_empty()
        || scope.ports.contains(&0)
        || scope.ports.len() > 32
    {
        return Err(Fault::bad("预览权限需指定 1 到 32 个非零端口"));
    }
    if let Some(sid) = &scope.sandbox {
        // 与实例释放串行，避免清理完成后又出现指向已释放实例的调试凭据。
        let doc: V = sqlx::query_scalar(
            "SELECT doc FROM sessions WHERE team=$1 AND id=$2 AND state <> 'deleted' FOR SHARE",
        )
        .bind(&u.team)
        .bind(sid)
        .fetch_one(&mut **tx)
        .await?;
        let s: Session = serde_json::from_value(doc)?;
        if s.cfg.trial
            || s.cfg.warm.is_some()
            || !s.cfg.exclusive.is_empty()
            || (key["debug"] == true
                && (s.state != "running" || s.light_sleep || !s.cfg.env.is_empty()))
        {
            return Err(Fault::denied());
        }
    }
    if let Some(template) = &scope.template
        && !catalog::builtins().iter().any(|t| t["id"] == *template)
    {
        // 名称可复用，策略只接受本工作区不可变的模板 ID。
        sqlx::query("SELECT id FROM objects WHERE team=$1 AND id=$2 AND kind='template'")
            .bind(&u.team)
            .bind(template)
            .fetch_one(&mut **tx)
            .await?;
    }
    key["policy"] = json!(scope);
    Ok(())
}

impl User {
    pub fn allows(&self, action: Action) -> bool {
        self.key_scope
            .as_ref()
            .is_none_or(|p| p.actions.contains(&action))
    }

    // 列表和单项查询用相同资源范围，先过滤再分页。
    pub fn resource_scope(&self) -> (Option<&str>, Option<&str>) {
        self.key_scope.as_ref().map_or((None, None), |p| {
            (p.sandbox.as_deref(), p.template.as_deref())
        })
    }

    pub fn check_target(&self, sid: &str, template: &str) -> Result<()> {
        let (sandbox, allowed_template) = self.resource_scope();
        if sandbox.is_some_and(|id| id != sid) || allowed_template.is_some_and(|id| id != template)
        {
            return Err(Fault::denied());
        }
        Ok(())
    }

    pub fn check_instance(&self, s: &Session) -> Result<()> {
        self.check_target(&s.id, &s.cfg.template)?;
        self.check_env(&s.cfg)
    }

    pub fn check_creation(&self, cfg: &Config) -> Result<()> {
        // 解析别名后再核对实际模板。快照恢复还需要快照权限，不能把任意卷挂到授权实例。
        self.check_target("", &cfg.template)?;
        if !self.allows(Lifecycle)
            || (cfg.source.is_some() && !self.allows(Snapshots))
            || (self.key_scope.is_some() && (!cfg.mounts.is_empty() || cfg.keep_workspace))
        {
            return Err(Fault::denied());
        }
        Ok(())
    }

    pub fn check_preview(&self, s: &Session, port: u16) -> Result<()> {
        self.check_instance(s)?;
        if !self.allows(Preview)
            || self
                .key_scope
                .as_ref()
                .is_some_and(|p| !p.ports.contains(&port))
        {
            return Err(Fault::denied());
        }
        Ok(())
    }
}

pub fn authorize(c: &Call) -> Result<()> {
    let u = &c.user;
    if u.key_scope.is_none() {
        return Ok(());
    }
    let p: Vec<_> = c.path.trim_start_matches('/').split('/').collect();
    if let ["sandboxes", sid, ..] = p.as_slice()
        && (c.sid.is_empty() || c.sid != *sid)
    {
        return Err(Fault::denied());
    }
    let allowed = match (c.method.as_str(), p.as_slice()) {
        ("GET", ["capabilities"]) => u.allows(Read),
        ("GET" | "DELETE", ["operations", _]) => u.allows(Lifecycle),
        ("GET", ["sandboxes"] | ["sandboxes", _] | ["sandboxes", _, "metrics" | "network"]) => {
            u.allows(Read)
        }
        ("GET", ["sandboxes", _, "commands"] | ["sandboxes", _, "commands", _, "logs"]) => {
            u.allows(Execute)
        }
        ("POST", ["sandboxes", _, "connect"]) => {
            u.allows(Lifecycle) || u.allows(Execute) || u.allows(Files) || u.allows(Preview)
        }
        ("POST", ["sandboxes"]) => u.allows(Lifecycle) && u.resource_scope().0.is_none(),
        ("POST", ["sandboxes", _, "pause" | "resume" | "timeout"])
        | ("DELETE", ["sandboxes", _])
        | ("PUT", ["sandboxes", _, "network"])
        | ("PATCH", ["sandboxes", _] | ["sandboxes", _, "resources"]) => u.allows(Lifecycle),
        ("POST", ["sandboxes", _, "snapshots"])
        | ("GET", ["snapshots"])
        | ("DELETE", ["templates" | "snapshots", _]) => u.allows(Snapshots),
        // 跨实例和卷操作会触及授权范围外的资源，绑定单实例或模板的密钥不能越界。
        ("POST", ["sandboxes", _, "subtasks"]) => {
            u.allows(Lifecycle)
                && u.allows(Execute)
                && u.allows(Files)
                && u.resource_scope() == (None, None)
        }
        ("POST", ["sandboxes", _, "volume-mounts" | "fc-volume-mounts"]) => {
            u.allows(Lifecycle) && u.allows(Files) && u.resource_scope() == (None, None)
        }
        ("GET", ["sandboxes", _, "lineage"]) => {
            u.allows(Read) && u.allows(Snapshots) && u.resource_scope() == (None, None)
        }
        ("POST", ["sandboxes", _, "fork"]) => {
            u.allows(Lifecycle) && u.allows(Snapshots) && u.resource_scope() == (None, None)
        }
        ("GET", ["sandboxes", _, "s3"])
        | ("POST", ["sandboxes", _, "s3", _, "list" | "import" | "export"]) => {
            u.allows(Files) && u.allows(Egress)
        }
        ("GET", ["health"]) => u.allows(Execute) || u.allows(Files),
        ("GET" | "POST", ["files"]) | ("POST", ["filesystem.Filesystem", _]) => u.allows(Files),
        ("POST", ["process.Process", _] | ["execute"]) | (_, ["contexts", ..]) => u.allows(Execute),
        _ => false,
    };
    if !allowed {
        return Err(Fault::denied());
    }
    Ok(())
}
