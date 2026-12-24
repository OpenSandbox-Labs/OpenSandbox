// Sandbox 2026-08-20 的模板管理子集。身份只取自 OpenSandbox 工作区密钥。
use crate::{gateway::Call, model::*, resources};
use serde_json::{Value as V, json};

fn fields(value: &V, allowed: &[&str]) -> Result<()> {
    let obj = value
        .as_object()
        .ok_or_else(|| Fault::bad("配置应为对象"))?;
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Fault::bad("包含 OpenSandbox 暂不支持的模板字段"));
    }
    Ok(())
}

// 仅 RUN 接受脚本。其他参数按字面量引用，避免目录和环境值触发命令替换。
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn init_script(steps: &V) -> Result<String> {
    let steps = steps
        .as_array()
        .ok_or_else(|| Fault::bad("steps 应为数组"))?;
    let mut script = String::new();
    for step in steps {
        fields(step, &["type", "args"])?;
        let args = step["args"]
            .as_array()
            .ok_or_else(|| Fault::bad("args 应为字符串数组"))?
            .iter()
            .map(|arg| arg.as_str().ok_or_else(|| Fault::bad("步骤参数应为字符串")))
            .collect::<Result<Vec<_>>>()?;
        match (step["type"].as_str(), args.as_slice()) {
            // 沙箱只提供普通用户。USER 不改变身份，也不允许单条 RUN 提权。
            (Some("USER"), ["user"]) => script.push_str("test \"$(id -u)\" = 1000 || exit 1\n"),
            (Some("WORKDIR"), [path]) if path.starts_with('/') => {
                let dir = quoted(path);
                script.push_str(&format!("mkdir -p -- {dir} && cd -- {dir} || exit 1\n"));
            }
            (Some("ENV"), pairs) if !pairs.is_empty() && pairs.len() % 2 == 0 => {
                for pair in pairs.chunks_exact(2) {
                    crate::catalog::envs(&json!({(pair[0]):pair[1]}))?;
                    script.push_str(&format!(
                        "export {}={} || exit 1\n",
                        pair[0],
                        quoted(pair[1])
                    ));
                }
            }
            // 每条 RUN 使用独立 shell，命令内的 cd、export 不影响后续步骤。
            (Some("RUN"), [cmd] | [cmd, "user"]) if !cmd.trim().is_empty() => {
                script.push_str(&format!("/bin/bash -c {} || exit 1\n", quoted(cmd)));
            }
            _ => {
                return Err(Fault::bad(
                    "步骤或参数无效，仅支持普通用户 user 的 USER、WORKDIR、ENV、RUN",
                ));
            }
        }
    }
    Ok(script)
}

fn build_input(body: &V, create: bool) -> Result<V> {
    let mut out = json!({});
    if create {
        fields(body, &["teamID", "name", "runtimeConfig"])?;
        out["name"] = body["name"].clone();
    } else {
        fields(body, &["runtimeConfig"])?;
    }
    let runtime = &body["runtimeConfig"];
    fields(runtime, &["cpu", "memorySize", "diskSize", "sandboxConfig"])?;
    for (key, target) in [
        ("cpu", "cpuCount"),
        ("memorySize", "memoryMB"),
        ("diskSize", "diskSizeMB"),
    ] {
        if let Some(v) = runtime.get(key) {
            if !v.is_number() {
                return Err(Fault::bad("模板规格应为数字"));
            }
            out[target] = v.clone();
        }
    }
    if let Some(config) = runtime.get("sandboxConfig") {
        fields(config, &["image", "startCommand", "readyCommand", "steps"])?;
        for (key, value) in config.as_object().unwrap() {
            if key == "steps" {
                out["initCommand"] = json!(init_script(value)?);
                out["_steps"] = value.clone();
                continue;
            }
            if !value.is_string() {
                return Err(Fault::bad("镜像与命令应为字符串"));
            }
            out[key] = value.clone();
        }
    }
    if out == json!({}) {
        return Err(Fault::bad("请提供模板更新内容"));
    }
    Ok(out)
}

fn view(row: &V) -> V {
    // 更新失败时旧版本仍可运行，不能把回滚后的 ready 误报为本次更新成功。
    let state = match row["status"].as_str() {
        Some("building") if row["_fallback"].is_object() => "updating",
        Some("building") => "building",
        Some("ready") if row["history"][0]["status"] == "failed" => "updateFailed",
        Some("ready") => "ready",
        _ => "error",
    };
    let mut status = json!({"state":state});
    if matches!(state, "error" | "updateFailed") {
        status["reason"] = json!({"message":row["lastError"]});
    }
    if !matches!(state, "building" | "updating") {
        status["finishedAt"] = json!(iso(row["updatedAt"].as_f64().unwrap_or_default()));
    }
    // 显式投影，避免将环境密文、历史版本和内部挂载信息带进公开响应。
    let mut out = json!({"templateID":row["id"],"teamID":row["team"],"name":row["name"],
        "createdTime":iso(row["createdAt"].as_f64().unwrap_or_default()),"status":status,
        "runtimeConfig":{"cpu":row["cpuCount"],"memorySize":row["memoryMB"],"diskSize":row["diskSizeMB"],
            "sandboxConfig":{"image":row["image"],"startCommand":row["startCommand"],"readyCommand":row["readyCommand"]}}});
    if row["_steps"].is_array() {
        out["runtimeConfig"]["sandboxConfig"]["steps"] = row["_steps"].clone();
    }
    out
}

pub async fn dispatch(c: &Call, sub: &[&str]) -> Result<V> {
    if c.user.role != "api" || c.user.key_scope.is_some() {
        return Err(Fault::denied());
    }
    let create = c.method == "POST" && sub.is_empty();
    let list = c.method == "GET" && sub.is_empty();
    for key in c.query.keys() {
        if !(key == "teamID" && !create
            || list && matches!(key.as_str(), "prefix" | "maxResults" | "nextToken"))
        {
            return Err(Fault::bad("不支持的模板查询参数"));
        }
    }
    let body = c.body()?;
    let team = if create {
        body["teamID"].as_str()
    } else {
        c.query.get("teamID").map(String::as_str)
    };
    if team != Some(c.user.team.as_str()) {
        return Err(Fault::denied());
    }
    let mut result = json!({"requestId":c.rid,"code":"200","message":"success"});
    match (c.method.as_str(), sub) {
        ("POST", []) | ("PUT", [_]) => {
            let built =
                resources::build_body(c, sub.first().copied(), build_input(&body, create)?).await?;
            result["templateID"] = built["id"].clone();
        }
        ("GET", []) => {
            let limit = c
                .query
                .get("maxResults")
                .map_or("20", String::as_str)
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| Fault::bad("maxResults 范围为 1 到 100"))?;
            let mut rows = c.st.items(&c.user.team, "template").await?;
            rows.retain(|r| {
                r["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with(c.q("prefix")))
            });
            let start = if c.q("nextToken").is_empty() {
                0
            } else {
                rows.iter()
                    .position(|r| r["id"] == c.q("nextToken"))
                    .ok_or_else(|| Fault::bad("nextToken 无效"))?
                    + 1
            };
            let page = &rows[start..rows.len().min(start + limit)];
            result["maxResults"] = json!(limit);
            result["templates"] = V::Array(page.iter().map(view).collect());
            if start + limit < rows.len() {
                result["nextToken"] = page[limit - 1]["id"].clone();
            }
        }
        ("GET" | "DELETE", [id]) => {
            let row = c.st.item(&c.user.team, "template", id).await?;
            if row["id"] != *id {
                return Err(Fault::absent());
            }
            if c.method == "DELETE" {
                resources::delete(c, "template", id).await?;
            } else {
                result = merge(result, view(&row));
            }
        }
        _ => return Err(Fault::absent()),
    }
    Ok(result)
}
