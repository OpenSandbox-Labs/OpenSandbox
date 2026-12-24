use crate::model::*;
use serde_json::{Value as V, json};

// 名称、说明、必填与可选参数同时决定发现结果和调用校验，避免公布与实际执行两套名单。
pub(super) struct Tool {
    pub name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}
const fn tool(
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
) -> Tool {
    Tool {
        name,
        description,
        required,
        optional,
    }
}
pub(super) const TOOLS: &[Tool] = &[
    tool(
        "sandbox_list",
        "分页列出工作区运行中和暂停的沙箱。",
        &[],
        &["limit", "nextToken"],
    ),
    tool(
        "sandbox_status",
        "查询状态、规格、租期与代次，不唤醒沙箱。",
        &["sandboxID"],
        &[],
    ),
    tool(
        "sandbox_create",
        "从模板或快照 ID 创建。一次操作固定一个幂等键，响应丢失时复用原参数。",
        &["idempotencyKey"],
        &[
            "templateID",
            "visibility",
            "cpuCount",
            "memoryMB",
            "diskSizeMB",
            "timeout",
            "idleSeconds",
            "lightSleepAfterSeconds",
            "autoPause",
            "autoResume",
            "protectBackground",
            "allowedPorts",
        ],
    ),
    tool(
        "sandbox_connect",
        "连接或恢复已暂停沙箱，返回有效规格和租期。",
        &["sandboxID"],
        &["timeout"],
    ),
    tool(
        "sandbox_renew",
        "重设运行租期，timeout 为从现在起的秒数。",
        &["sandboxID", "timeout"],
        &[],
    ),
    tool(
        "sandbox_resize",
        "调整 CPU 核数、内存或工作盘 MiB，至少指定一项。",
        &["sandboxID"],
        &["cpuCount", "memoryMB", "diskSizeMB"],
    ),
    tool(
        "sandbox_pause",
        "保存内存及工作盘，释放计算资源。",
        &["sandboxID"],
        &[],
    ),
    tool(
        "sandbox_delete",
        "永久释放沙箱与临时工作盘，另存快照需单独清理。",
        &["sandboxID"],
        &[],
    ),
    tool(
        "snapshot_create",
        "另存完整内存快照，可将返回的 snapshotID 用作 templateID。",
        &["sandboxID"],
        &["name", "retentionSeconds"],
    ),
    tool(
        "snapshot_list",
        "分页查询可用快照。",
        &[],
        &["limit", "nextToken"],
    ),
    tool(
        "snapshot_delete",
        "按不可变的快照 ID 永久删除。",
        &["snapshotID"],
        &[],
    ),
    tool(
        "file_list",
        "列出工作区中的目录。",
        &["sandboxID", "path"],
        &[],
    ),
    tool(
        "file_read",
        "按字节分页读取文件。使用 nextOffset 续读，非 UTF-8 返回 Base64。",
        &["sandboxID", "path"],
        &["offset"],
    ),
    tool(
        "file_write",
        "在沙箱中写入或覆盖 UTF-8 文本文件。",
        &["sandboxID", "path", "content"],
        &[],
    ),
    tool(
        "file_delete",
        "删除指定的文件或目录。",
        &["sandboxID", "path"],
        &[],
    ),
    tool(
        "code_run",
        "在可复用的代码上下文执行代码，返回输出与结果事件。",
        &["sandboxID", "language", "code"],
        &["seconds"],
    ),
    tool(
        "command_run",
        "command 交给 Bash，argv 原样启动程序，二选一。background=true 立即返回 PID，否则最多等 15 秒。观察超时后用原 PID 续读，勿重放。",
        &["sandboxID"],
        &["command", "argv", "background", "seconds", "cwd", "stdin"],
    ),
    tool(
        "command_list",
        "列出当前及近期命令的 PID、状态和日志长度，不返回原始命令行。",
        &["sandboxID"],
        &[],
    ),
    tool(
        "command_logs",
        "读取一页增量日志，按 nextStdout、nextStderr 字节游标续读。truncated 表示历史有缺口。",
        &["sandboxID", "pid"],
        &["stdoutOffset", "stderrOffset"],
    ),
    tool(
        "command_wait",
        "有界等待后返回一页增量日志。waitTimedOut 仅为观察超时，任务未被取消。",
        &["sandboxID", "pid"],
        &["stdoutOffset", "stderrOffset", "waitSeconds"],
    ),
    tool(
        "command_input",
        "向启用 stdin 的后台命令写入文本或关闭输入。",
        &["sandboxID", "pid", "content"],
        &["close"],
    ),
    tool(
        "command_cancel",
        "请求终止后台命令。使用 command_wait 确认实际退出。",
        &["sandboxID", "pid"],
        &[],
    ),
    tool(
        "endpoint_get",
        "在沙箱内 GET 已授权端口的相对路径，返回状态码和响应正文。",
        &["sandboxID", "port"],
        &["path"],
    ),
    tool(
        "tools_search",
        "在当前身份可见的工具中按名称或说明查找。",
        &["query"],
        &[],
    ),
];

fn property(tool: &str, k: &str) -> V {
    match k {
        "autoPause" | "autoResume" | "protectBackground" | "background" | "stdin" | "close" => {
            json!({"type":"boolean"})
        }
        "visibility" => json!({"type":"string","enum":["workspace","private"]}),
        "language" => json!({"type":"string","enum":["javascript","python"]}),
        "cpuCount" => json!({"type":"number","minimum":0.25,"maximum":16,"multipleOf":0.25}),
        "argv" => {
            json!({"type":"array","items":{"type":"string","maxLength":65536},"minItems":1,"maxItems":64})
        }
        "allowedPorts" => {
            json!({"type":"array","items":{"type":"integer","minimum":1,"maximum":65535},"maxItems":32})
        }
        "idempotencyKey" => json!({"type":"string","minLength":1,"maxLength":128}),
        "sandboxID" | "snapshotID" | "templateID" | "path" | "name" | "code" | "command"
        | "cwd" | "query" | "nextToken" => json!({"type":"string","minLength":1}),
        "content" => json!({"type":"string"}),
        _ => {
            let (lo, hi) = match k {
                "memoryMB" => (128, 32768),
                "diskSizeMB" => (16, 204800),
                "timeout" | "idleSeconds" => (1, 604800),
                "lightSleepAfterSeconds" => (0, 604799),
                "retentionSeconds" => (60, 2592000),
                "seconds" if tool == "command_run" => (1, 604800),
                "seconds" => (1, 60),
                "waitSeconds" => (0, 20),
                "pid" => (2, u32::MAX as i64),
                "limit" => (1, 100),
                "port" => (1, 65535),
                _ => (0, 9_007_199_254_740_991),
            };
            json!({"type":"integer","minimum":lo,"maximum":hi})
        }
    }
}
impl Tool {
    pub(super) fn allowed(&self, u: &User) -> bool {
        (u.access != "viewer"
            || matches!(
                self.name,
                "sandbox_list" | "sandbox_status" | "snapshot_list" | "tools_search"
            ))
            && u.mcp_tools
                .as_ref()
                .is_none_or(|tools| tools.iter().any(|t| t == self.name))
    }
    fn schema(&self) -> V {
        let properties: V = self
            .required
            .iter()
            .chain(self.optional)
            .map(|k| (*k, property(self.name, k)))
            .collect();
        let mut schema = json!({"type":"object","required":self.required,"properties":properties,"additionalProperties":false});
        if self.name == "command_run" {
            schema["oneOf"] = json!([{"required":["command"]},{"required":["argv"]}]);
        }
        json!({"name":self.name,"description":self.description,"inputSchema":schema})
    }
    pub(super) fn validate(&self, b: &V) -> Result<()> {
        if self.name == "command_run" && b.get("command").is_some() == b.get("argv").is_some() {
            return Err(Fault::bad("command 与 argv 必须二选一"));
        }
        for k in self.required {
            if b.get(*k).is_none() {
                return Err(Fault::bad(format!("缺少必填参数 {k}")));
            }
        }
        for (k, v) in b
            .as_object()
            .ok_or_else(|| Fault::bad("工具参数须为对象"))?
        {
            if !(self.required.contains(&k.as_str()) || self.optional.contains(&k.as_str())) {
                return Err(Fault::bad("存在未声明的工具参数"));
            }
            let p = property(self.name, k);
            let valid = match p["type"].as_str() {
                Some("boolean") => v.is_boolean(),
                Some("integer") => v.as_i64().is_some_and(|n| {
                    n >= p["minimum"].as_i64().unwrap() && n <= p["maximum"].as_i64().unwrap()
                }),
                Some("number") => v.is_number(),
                Some("array") if k == "argv" => v
                    .as_array()
                    .is_some_and(|a| (1..=64).contains(&a.len()) && a.iter().all(V::is_string)),
                Some("array") => v.is_array(),
                _ => v.as_str().is_some_and(|s| !s.is_empty() || k == "content"),
            };
            if !valid || p["enum"].as_array().is_some_and(|items| !items.contains(v)) {
                return Err(Fault::bad(format!("工具参数 {k} 的格式或范围无效")));
            }
        }
        if let Some(id) = b["sandboxID"].as_str()
            && !(id.starts_with("rl-") && safe_id(id))
        {
            return Err(Fault::bad("沙箱 ID 无效"));
        }
        Ok(())
    }
}

pub fn scopes(v: &V) -> Result<Vec<String>> {
    let list: Vec<String> = serde_json::from_value(v.clone())?;
    if list.is_empty()
        || list.len() > TOOLS.len()
        || list.iter().any(|k| !TOOLS.iter().any(|t| t.name == k))
    {
        return Err(Fault::bad("请指定有效的 MCP 工具名单"));
    }
    Ok(list)
}

pub(super) fn tools(u: &User, query: &str) -> V {
    let q = query.trim().to_lowercase();
    let items: Vec<_> = TOOLS
        .iter()
        .filter(|t| {
            t.allowed(u) && (t.name.contains(&q) || t.description.to_lowercase().contains(&q))
        })
        .map(Tool::schema)
        .collect();
    json!({"tools":items})
}
