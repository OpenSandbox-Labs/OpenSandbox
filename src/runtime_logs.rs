//! 工作区自选的命令输出，独立于请求追踪、审计和实例生命周期。
use crate::{
    catalog,
    gateway::Call,
    model::*,
    store::{Store, audit_tx},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value as V, json};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runtime_log_settings (
 team text REFERENCES teams(id), template text, enabled_at float8 NOT NULL,
 PRIMARY KEY(team,template)
);
CREATE TABLE IF NOT EXISTS runtime_logs (
 team text REFERENCES teams(id), template text NOT NULL, sid text, ts float8 NOT NULL,
 process text, stream text, pos bigint, content text NOT NULL, truncated boolean NOT NULL,
 PRIMARY KEY(team,sid,process,stream,pos)
);
CREATE INDEX IF NOT EXISTS runtime_logs_time ON runtime_logs(ts);
CREATE INDEX IF NOT EXISTS runtime_logs_team ON runtime_logs(team,ts DESC);
CREATE INDEX IF NOT EXISTS runtime_logs_instance ON runtime_logs(team,sid,ts DESC);
";

pub async fn manage(c: &Call) -> Result<V> {
    // 日志可能含业务数据，只有当前工作区所有者可配置、检索。
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    let team = &c.user.team;
    if c.method == "PUT" {
        let b = c.body()?;
        let template = b["templateID"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Fault::bad("请选择模板"))?;
        let enabled = b["enabled"]
            .as_bool()
            .ok_or_else(|| Fault::bad("请选择是否采集"))?;
        if enabled
            && !catalog::builtins().iter().any(|t| t["id"] == template)
            && c.st.item(team, "template", template).await?["id"] != template
        {
            return Err(Fault::absent());
        }
        let mut tx = c.st.db.begin().await?;
        if enabled {
            sqlx::query("INSERT INTO runtime_log_settings VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(team)
                .bind(template)
                .bind(now())
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM runtime_log_settings WHERE team=$1 AND template=$2")
                .bind(team)
                .bind(template)
                .execute(&mut *tx)
                .await?;
        }
        audit_tx(
            &mut tx,
            &c.user,
            "logs.configure",
            template,
            if enabled { "开启" } else { "关闭" },
            &c.rid,
        )
        .await?;
        tx.commit().await?;
        return Ok(json!({"templateID":template,"enabled":enabled}));
    }
    if c.method != "GET" {
        return Err(Fault::absent());
    }
    let time = |key, default| -> Result<f64> {
        if c.q(key).is_empty() {
            return Ok(default);
        }
        c.q(key)
            .parse::<f64>()
            .ok()
            .filter(|t| t.is_finite() && *t >= 0.)
            .ok_or_else(|| Fault::bad("时间需为 Unix 秒"))
    };
    let ts = now();
    let floor = ts - 7. * 86400.;
    let start = time("start", 0.)?;
    let end = time("end", ts)?;
    if start > end {
        return Err(Fault::bad("开始时间不能晚于结束时间"));
    }
    let templates: Vec<String> = sqlx::query_scalar(
        "SELECT template FROM runtime_log_settings WHERE team=$1 ORDER BY template",
    )
    .bind(team)
    .fetch_all(&c.st.db)
    .await?;
    let logs: Vec<V> = sqlx::query_scalar(
        "SELECT jsonb_build_object('timestamp',ts,'sandboxID',sid,'templateID',template,
         'stream',stream,'text',content,'truncated',truncated) FROM runtime_logs
         WHERE team=$1 AND ts BETWEEN $2 AND $3 AND stream <> 'spawn'
         AND ($4='' OR sid=$4) AND ($5='' OR template=$5)
         ORDER BY ts DESC, sid, process, stream, pos DESC LIMIT 100",
    )
    .bind(team)
    .bind(start.max(floor))
    .bind(end)
    .bind(c.q("sandboxID"))
    .bind(c.q("templateID"))
    .fetch_all(&c.st.db)
    .await?;
    Ok(json!({"templates":templates,"retentionDays":7,"logs":logs}))
}

fn sanitize(bytes: &[u8], env: &std::collections::BTreeMap<String, String>) -> String {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return "[binary]".into();
    };
    if text.contains('\0') {
        return "[binary]".into();
    }
    // 不尝试解析任意格式的凭据，命中敏感字段或实例注入值时整行隐藏。
    text.split_inclusive('\n')
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            if [
                "authorization",
                "bearer ",
                "cookie",
                "password",
                "passwd",
                "secret",
                "token",
                "api_key",
                "apikey",
                "api-key",
                "accesskey",
                "private key",
                "sk-",
                "opensandbox_",
                "e2b_",
            ]
            .iter()
            .any(|field| lower.contains(*field))
                || env
                    .values()
                    .any(|v| !v.is_empty() && line.contains(v.as_str()))
            {
                if line.ends_with('\n') {
                    "[REDACTED]\n"
                } else {
                    "[REDACTED]"
                }
            } else {
                line
            }
        })
        .collect()
}

pub async fn capture(st: &Store, s: &Session, args: &V, reply: &V, rid: &str) {
    // 私有实例的命令不能进入工作区日志。写入失败也不能导致已执行的命令被重试。
    if !s.cfg.exclusive.is_empty() || !reply["error"].is_null() {
        return;
    }
    let op = args["op"].as_str().unwrap_or_default();
    let process = match op {
        "spawn" | "logs" => {
            let Some(pid) = reply["pid"].as_i64() else {
                return;
            };
            format!("{}:{pid}", s.generation)
        }
        "command" | "RunFile" => format!("call:{rid}"),
        _ => return,
    };
    // 首块可能随 spawn 到达，按原进程和偏移入库，避免后续续读丢失这段输出。
    let reply = if op == "spawn" && reply["firstChunk"].is_object() {
        &reply["firstChunk"]
    } else {
        reply
    };
    for (stream, next) in [
        ("spawn", ""),
        ("stdout", "nextStdout"),
        ("stderr", "nextStderr"),
    ] {
        let (content, pos, truncated) = if stream == "spawn" {
            if op != "spawn" {
                continue;
            }
            (String::new(), 0, false)
        } else {
            let Some(raw) = reply[stream].as_str().filter(|v| !v.is_empty()) else {
                continue;
            };
            let Ok(bytes) = STANDARD.decode(raw) else {
                continue;
            };
            let Ok(env) = catalog::open_env(st, &s.cfg) else {
                continue;
            };
            let n = bytes.len().min(8192);
            let pos = reply[next].as_i64().unwrap_or(bytes.len() as i64) - bytes.len() as i64;
            (
                sanitize(&bytes[..n], &env),
                pos,
                n < bytes.len() || reply["truncated"] == true,
            )
        };
        // 同一代次、进程和字节偏移只写一次。开关重置后，旧进程的续读不再入库。
        let _ = sqlx::query(
            "INSERT INTO runtime_logs(team,template,sid,ts,process,stream,pos,content,truncated)
             SELECT team,template,$3,$4,$5,$6,$7,$8,$9 FROM runtime_log_settings cfg
             WHERE team=$1 AND template=$2 AND (NOT $10 OR EXISTS (
               SELECT 1 FROM runtime_logs l WHERE l.team=$1 AND l.sid=$3 AND l.process=$5
               AND l.stream='spawn' AND l.ts >= cfg.enabled_at))
             ON CONFLICT DO NOTHING",
        )
        .bind(&s.team)
        .bind(&s.cfg.template)
        .bind(&s.id)
        .bind(now())
        .bind(&process)
        .bind(stream)
        .bind(pos)
        .bind(content)
        .bind(truncated)
        .bind(op == "logs")
        .execute(&st.db)
        .await;
    }
}
