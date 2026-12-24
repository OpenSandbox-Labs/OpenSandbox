//! Prometheus 只发布低基数的运营指标，实例 ID、账号、请求明细仅出现在鉴权后的排障界面。
use crate::{
    model::*,
    pools::{self, num},
    store::*,
};
use axum::{Router, extract::State, routing::get};
use redis::AsyncCommands;
use serde_json::Value as V;
use std::{fmt::Write, time::Duration};

async fn collect(st: &Store, out: &mut String) -> Result<()> {
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts")
        .fetch_one(&st.db)
        .await?;
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM applications WHERE status='pending'")
            .fetch_one(&st.db)
            .await?;
    let c: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()",
    )
    .fetch_one(&st.db)
    .await?;
    writeln!(
        out,
        "opensandbox_accounts {n}\nopensandbox_quota_pending {pending}\nopensandbox_pg_connections {c}"
    )
    .unwrap();
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT state,count(*) FROM sessions WHERE state<>'deleted' GROUP BY state")
            .fetch_all(&st.db)
            .await?;
    for state in [
        "starting",
        "running",
        "resuming",
        "pausing",
        "copying",
        "resizing",
        "paused",
        "interrupted",
        "failed",
        "deleting",
    ] {
        let count = rows.iter().find(|r| r.0 == state).map_or(0, |r| r.1);
        writeln!(out, "opensandbox_sandboxes{{state=\"{state}\"}} {count}").unwrap();
    }
    let window = now() - 300.;
    let req: Vec<(i32, i64)> =
        sqlx::query_as("SELECT status,count(*) FROM requests WHERE ts>$1 GROUP BY status")
            .bind(window)
            .fetch_all(&st.db)
            .await?;
    for (status, count) in req {
        writeln!(out, "opensandbox_requests_window{{status=\"{status}\"}} {count}").unwrap();
    }
    // 请求号、Trace、工作区、实例、PID 和错误文案仅用于鉴权后的诊断，指标标签由固定枚举产生。
    let outcomes: Vec<(String, i64)> =
        sqlx::query_as("SELECT outcome,count(*) FROM requests WHERE ts>$1 GROUP BY outcome")
            .bind(window)
            .fetch_all(&st.db)
            .await?;
    for outcome in [
        "success",
        "failed",
        "service_error",
        "timeout",
        "cancelled",
        "reader_timeout",
        "reader_closed",
        "revoked",
        "lease_lost",
        "unknown",
        "streaming",
        "rejected",
    ] {
        let count = outcomes
            .iter()
            .find(|(k, _)| k == outcome)
            .map_or(0, |r| r.1);
        writeln!(
            out,
            "opensandbox_request_outcomes_window{{outcome=\"{outcome}\"}} {count}"
        )
        .unwrap();
    }
    let phases:Vec<(String,f64)>=sqlx::query_as("SELECT key,percentile_cont(.95) WITHIN GROUP(ORDER BY value::float8)
        FROM requests CROSS JOIN LATERAL jsonb_each_text(trace->'stages') WHERE ts>$1
        AND key IN ('admission','queue','wake','startup','execute','commit','headers','stream','firstFrame','lastFrame') GROUP BY key")
        .bind(window).fetch_all(&st.db).await?;
    for (phase, ms) in phases {
        writeln!(
            out,
            "opensandbox_request_stage_ms{{stage=\"{phase}\",quantile=\"0.95\"}} {ms}"
        )
        .unwrap();
    }
    let pending:i64=sqlx::query_scalar("SELECT count(*) FROM oncall_delivery d JOIN incidents i ON i.id=d.incident
        WHERE d.delivered IS NULL AND d.status IS NOT NULL AND (d.kind='resolved' OR i.state='open')")
        .fetch_one(&st.db).await?;
    writeln!(out, "opensandbox_oncall_retrying {pending}").unwrap();
    let times:Vec<(String,f64)>=sqlx::query_as("SELECT action,percentile_cont(.95) WITHIN GROUP (ORDER BY ms) FROM events
        WHERE ts>$1 AND action IN ('create','pause','resume','wake','idle','resize','snapshot','command','code') GROUP BY action")
        .bind(window).fetch_all(&st.db).await?;
    for (op, t) in times {
        writeln!(
            out,
            "opensandbox_lifecycle_ms{{operation=\"{op}\",quantile=\"0.95\"}} {t}"
        )
        .unwrap();
    }
    let ratios:V=sqlx::query_scalar("WITH a AS (SELECT account,count(*) total,count(*) FILTER (WHERE active) running,
        coalesce(sum(cpu) FILTER (WHERE active OR doc->'cfg' ? 'autoscaling'),0) cpu,coalesce(sum(memory_mb) FILTER (WHERE active OR doc->'cfg' ? 'autoscaling'),0) mem,
        sum(disk_mb) disk FROM sessions WHERE state<>'deleted' GROUP BY account)
        SELECT jsonb_build_object('active',max(running/(limits->>'active')::float8),
            'sessions',max(total/(limits->>'sessions')::float8),'cpuCount',max(cpu/(limits->>'cpuCount')::float8),
            'memoryMB',max(mem/(limits->>'memoryMB')::float8),'diskSizeMB',max(disk/(limits->>'diskSizeMB')::float8))
        FROM accounts u JOIN a ON u.id=a.account").fetch_one(&st.db).await?;
    for k in ["active", "sessions", "cpuCount", "memoryMB", "diskSizeMB"] {
        writeln!(
            out,
            "opensandbox_quota_max_ratio{{resource=\"{k}\"}} {}",
            num(&ratios, k)
        )
        .unwrap();
    }
    for p in pools::overview(st).await? {
        let pool = p["id"].as_str().unwrap();
        writeln!(
            out,
            "opensandbox_pool_missing_samples{{pool=\"{pool}\"}} {}",
            num(&p, "missing")
        )
        .unwrap();
        writeln!(
            out,
            "opensandbox_pool_saturated{{pool=\"{pool}\"}} {}",
            i32::from(p["admission"] == "saturated")
        )
        .unwrap();
        writeln!(
            out,
            "opensandbox_pool_threshold_ratio{{pool=\"{pool}\"}} {}",
            num(&p, "threshold")
        )
        .unwrap();
        writeln!(
            out,
            "opensandbox_pool_connected{{pool=\"{pool}\"}} {}",
            i32::from(p["fresh"] == true && p["probe"]["connected"] == true)
        )
        .unwrap();
        for k in ["active", "cpuCount", "memoryMB", "diskSizeMB"] {
            let capacity = num(&p["capacity"], k);
            let used = num(&p["allocated"], k);
            writeln!(
                out,
                "opensandbox_pool_capacity{{pool=\"{pool}\",resource=\"{k}\"}} {capacity}"
            )
            .unwrap();
            writeln!(
                out,
                "opensandbox_pool_reserved{{pool=\"{pool}\",resource=\"{k}\"}} {used}"
            )
            .unwrap();
            if capacity > 0. {
                writeln!(
                    out,
                    "opensandbox_pool_watermark_ratio{{pool=\"{pool}\",resource=\"{k}\"}} {}",
                    used / capacity
                )
                .unwrap();
            }
        }
        for (label, field) in [("online", "onlineNodes"), ("schedulable", "readyNodes")] {
            writeln!(
                out,
                "opensandbox_pool_nodes{{pool=\"{pool}\",state=\"{label}\"}} {}",
                num(&p, field)
            )
            .unwrap();
        }
        for k in ["cpuCount", "memoryBytes", "diskBytes"] {
            if p["actual"][k].is_null() {
                continue;
            }
            writeln!(
                out,
                "opensandbox_pool_actual{{pool=\"{pool}\",resource=\"{k}\"}} {}",
                num(&p["actual"], k)
            )
            .unwrap();
        }
        for node in p["nodes"].as_array().unwrap() {
            let id = node["id"].as_str().unwrap();
            let age = if num(node, "heartbeat") > 0. {
                (now() - num(node, "heartbeat")).max(0.)
            } else {
                86400.
            };
            writeln!(
                out,
                "opensandbox_node_heartbeat_age_seconds{{node=\"{id}\"}} {age}"
            )
            .unwrap();
            writeln!(
                out,
                "opensandbox_node_available_bytes{{node=\"{id}\"}} {}",
                num(&node["health"], "storageFree")
            )
            .unwrap();
            let size:f64=sqlx::query_scalar("SELECT coalesce(sum((doc->>'size')::float8),0) FROM sessions WHERE node=$1 AND state='paused'")
                .bind(id).fetch_one(&st.db).await?;
            writeln!(out, "opensandbox_checkpoint_bytes{{node=\"{id}\"}} {size}").unwrap();
        }
    }
    Ok(())
}

async fn metrics(State(st): State<Store>) -> String {
    let mut out = String::new();
    // ACK 故障不能侵占 Prometheus 的四秒抓取预算，读取后台预先生成的汇总。
    crate::ack_ops::append_metrics(&mut out).await;
    let pg = tokio::time::timeout(
        Duration::from_millis(600),
        sqlx::query("SELECT 1").execute(&st.db),
    )
    .await
    .is_ok_and(|r| r.is_ok());
    let complete = pg
        && tokio::time::timeout(Duration::from_millis(2100), collect(&st, &mut out))
            .await
            .is_ok_and(|r| r.is_ok());
    writeln!(out, "opensandbox_collection_success {}", i32::from(complete)).unwrap();
    let mut rc = st.redis.clone();
    let info: redis::RedisResult<String> =
        redis::cmd("INFO").arg("memory").query_async(&mut rc).await;
    let redis = info.is_ok();
    if let Ok(info) = info {
        let bytes = info
            .lines()
            .find_map(|l| l.strip_prefix("used_memory:"))
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or_default();
        writeln!(out, "opensandbox_redis_used_memory_bytes {bytes}").unwrap();
        let test: bool = rc.exists(st.key("alert-test")).await.unwrap_or(false);
        writeln!(out, "opensandbox_alert_test {}", i32::from(test)).unwrap();
        let mut count = 0_i64;
        // SCAN 以本命名空间的活跃账号为界。监控不会枚举或暴露令牌值。
        let mut cursor = 0_u64;
        for _ in 0..32 {
            let Ok((next, keys)) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(st.key("inflight:*"))
                .arg("COUNT")
                .arg(128)
                .query_async::<(u64, Vec<String>)>(&mut rc)
                .await
            else {
                break;
            };
            if !keys.is_empty() {
                let mut q = redis::pipe();
                for k in keys {
                    q.zcount(k, (now() * 1000.) as i64, "+inf");
                }
                count += q
                    .query_async::<Vec<i64>>(&mut rc)
                    .await
                    .unwrap_or_default()
                    .iter()
                    .sum::<i64>();
            }
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        writeln!(out, "opensandbox_inflight {count}").unwrap();
    }
    let api = st
        .http
        .get(format!("{}/controlz", url(api_port())))
        .timeout(Duration::from_millis(750))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success());
    for (k, v) in [("postgres", pg), ("redis", redis), ("api", api)] {
        writeln!(
            out,
            "opensandbox_dependency_up{{dependency=\"{k}\"}} {}",
            i32::from(v)
        )
        .unwrap();
    }
    out
}
pub async fn serve() -> anyhow::Result<()> {
    let st = Store::connect(false).await?;
    let listener =
        tokio::net::TcpListener::bind(("127.0.0.1", port("OPENSANDBOX_EXPORTER_PORT", 19101))).await?;
    if crate::ack::enabled() {
        tokio::spawn(crate::ack_ops::refresh_metrics());
    }
    let background = st.clone();
    tokio::spawn(async move {
        loop {
            if let Ok(ids) = sqlx::query_scalar::<_, String>(
                "SELECT id FROM pools WHERE checked<$1 ORDER BY checked LIMIT 32",
            )
            .bind(now() - 30.)
            .fetch_all(&background.db)
            .await
            {
                for key in ids {
                    let _ = pools::check(&background, &key).await;
                }
            }
            if let Ok(rows) = pools::overview(&background).await {
                for p in rows {
                    if let Err(e) = pools::forecast::dispatch(&background, &p).await {
                        tracing::warn!(reason = e.reason, "worker scaling deferred");
                    }
                    let _ = sqlx::query("INSERT INTO watermarks VALUES($1,$2,$3,$4,$5)")
                        .bind(now())
                        .bind(p["id"].as_str())
                        .bind(&p["allocated"])
                        .bind(&p["capacity"])
                        .bind(&p["actual"])
                        .execute(&background.db)
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
    let app = Router::new()
        .route("/metrics", get(metrics))
        .route("/readyz", get(|| async { "ready" }))
        .with_state(st);
    axum::serve(listener, app)
        .with_graceful_shutdown(crate::worker::shutdown())
        .await?;
    Ok(())
}
