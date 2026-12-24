//! 工作区按有效配置试算。监控采样只作为核对依据，不参与单价乘算和配额准入。
use crate::{
    gateway::Call,
    model::*,
    observe,
    store::{Store, audit_tx},
};
use chrono::{DateTime, Datelike, Utc};
use serde::Serialize;
use serde_json::{Value as V, json};
use sqlx::{Row, postgres::PgRow};
use std::collections::BTreeMap;

const DAY: f64 = 86400.;
const OFFSET: f64 = 8. * 3600.;

fn local_date(ts: f64) -> chrono::NaiveDate {
    DateTime::<Utc>::from_timestamp((ts + OFFSET) as i64, 0)
        .unwrap()
        .date_naive()
}

fn month_start(ts: f64) -> f64 {
    let first = local_date(ts).with_day(1).unwrap();
    first.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() as f64 - OFFSET
}

fn window(c: &Call, ts: f64) -> Result<(f64, f64)> {
    let value = |k: &str, default: f64| {
        if c.q(k).is_empty() {
            return Ok(default);
        }
        c.q(k)
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| Fault::bad("时间需为 Unix 秒"))
    };
    let end = value("end", ts)?.min(ts);
    let start = if c.q("range") == "month" {
        month_start(ts)
    } else {
        value("start", end - value("range", DAY)?)?
    };
    if start < 0. || start >= end || end - start > 31. * DAY {
        return Err(Fault::bad("请选择不超过 31 天的有效时段"));
    }
    Ok((start, end))
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    seconds: f64,
    cpu_seconds: f64,
    #[serde(rename = "memoryGiBSeconds")]
    memory: f64,
    #[serde(rename = "diskGiBSeconds")]
    disk: f64,
    #[serde(rename = "pausedGiBSeconds")]
    paused: f64,
    #[serde(rename = "snapshotGiBSeconds")]
    snapshot: f64,
    #[serde(rename = "volumeGiBSeconds")]
    volume: f64,
    estimated_cny: f64,
}

impl Usage {
    fn add(&mut self, span: &PgRow, seconds: f64) {
        let retained = seconds * span.get::<i64, _>("bytes") as f64 / (1024 * MIB) as f64;
        match span.get::<&str, _>("kind") {
            "paused" => self.paused += retained,
            "snapshot" => self.snapshot += retained,
            "volume" => self.volume += retained,
            _ => {
                self.seconds += seconds;
                self.cpu_seconds += seconds * span.get::<f64, _>("cpu");
                self.memory += seconds * span.get::<i64, _>("memory_mb") as f64 / 1024.;
                self.disk += seconds * span.get::<i64, _>("disk_mb") as f64 / 1024.;
            }
        }
        self.estimated_cny += span.get::<f64, _>("hourly") * seconds / 3600.;
    }
}

// 消费预算始终按本月整个工作区核算，切换实例、模板和查询窗口不能使提醒消失。
const MONTH: &str = "SELECT b.team,b.amount,b.threshold,b.revision,
    coalesce(sum(s.hourly * greatest(0::float8,least(s.until,$2)-greatest(s.since,$1))/3600),0) AS spent,
    EXISTS(SELECT 1 FROM incidents i WHERE i.team=b.team AND i.reason='monthly_budget' AND i.resolved_at IS NULL) AS notified
    FROM spending_budgets b LEFT JOIN billing_spans s ON s.team=b.team AND s.since<$2 AND (s.until IS NULL OR s.until>$1)
    WHERE ($3::text IS NULL OR b.team=$3) GROUP BY b.team";

fn reached(row: &PgRow) -> bool {
    let limit = row.get::<f64, _>("amount");
    limit > 0.
        && row.get::<f64, _>("spent") >= limit * f64::from(row.get::<i32, _>("threshold")) / 100.
}

fn check_scope(c: &Call) -> Result<()> {
    let account = c.q("account");
    if !c.user.admin()
        && ((!c.q("team").is_empty() && c.q("team") != c.user.team)
            || (!account.is_empty() && account != c.user.account))
    {
        return Err(Fault::absent());
    }
    Ok(())
}

pub async fn report(c: &Call) -> Result<V> {
    check_scope(c)?;
    let ts = now();
    let (start, end) = window(c, ts)?;
    let team = observe::team(c);
    let account = c.q("account");
    // 只读当前工作区尚未删除实例的标签。运维侧不允许探查客户输入的标签值。
    let tag = if c.q("tag").is_empty() {
        None
    } else {
        if c.user.admin() {
            return Err(Fault::denied());
        }
        let (k, v) = c
            .q("tag")
            .split_once('=')
            .filter(|(k, _)| !k.is_empty())
            .ok_or_else(|| Fault::bad("标签格式应为键=值"))?;
        Some(json!({(k):v}))
    };
    let mut tx = c.st.db.begin().await?;
    // 让开放段、已结束段、预算和采样看到同一份已提交状态，避免变配/删除与对账并发时重复或漏计。
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (prices,storage_since):(V,f64)=sqlx::query_as("SELECT to_jsonb(p),s.data::text::float8 FROM billing_prices p CROSS JOIN settings s WHERE s.name='storageMeterSince'")
        .fetch_one(&mut *tx).await?;
    let rows=sqlx::query("SELECT b.* FROM billing_spans b
        WHERE ($1::text IS NULL OR b.team=$1) AND b.since<$3 AND (b.until IS NULL OR b.until>$2)
          AND ($4='' OR b.sid=$4) AND ($5='' OR b.template=$5) AND ($6='' OR b.account=$6)
          AND ($7::jsonb IS NULL OR EXISTS(SELECT 1 FROM sessions s WHERE s.team=b.team AND s.id=b.sid
                AND s.state<>'deleted' AND coalesce(s.doc->'cfg'->>'exclusive','') IN ('',$9)
                AND s.doc->'cfg'->'meta' @> $7))
          AND ($8='' OR b.resource=$8)
        ORDER BY b.since,b.team,b.resource LIMIT 10001")
        .bind(team).bind(start).bind(end).bind(c.q("sid")).bind(c.q("template")).bind(account).bind(&tag).bind(c.q("resource")).bind(c.user.subject())
        .fetch_all(&mut *tx).await?;

    let samples:V=sqlx::query_scalar("SELECT jsonb_build_object('count',count(*),
        'peakCores',max((a.values_json->>'cores')::float8),'peakMemoryBytes',max((a.values_json->>'memoryBytes')::bigint),
        'peakDiskBytes',max((a.values_json->>'diskBytes')::bigint))
        FROM samples a JOIN teams t ON a.team=t.id LEFT JOIN sessions s ON s.id=a.sid AND s.team=a.team
        WHERE ($1::text IS NULL OR a.team=$1) AND a.ts>=$2 AND a.ts<$3 AND ($4='' OR a.sid=$4)
        AND ($5='' OR s.template=$5) AND ($6='' OR t.account=$6)
        AND ($7::jsonb IS NULL OR (coalesce(s.doc->'cfg'->>'exclusive','') IN ('',$9) AND s.doc->'cfg'->'meta' @> $7)) AND ($8='' OR a.sid=$8)")
        .bind(team).bind(start).bind(end).bind(c.q("sid")).bind(c.q("template")).bind(account).bind(&tag).bind(c.q("resource")).bind(c.user.subject())
        .fetch_one(&mut *tx).await?;
    let month = month_start(ts);
    let budget = if !c.user.admin() {
        sqlx::query(MONTH)
            .bind(month)
            .bind(ts)
            .bind(team)
            .fetch_optional(&mut *tx)
            .await?
            .map(|b| {
                json!({"amount":b.get::<f64,_>("amount"),"spent":b.get::<f64,_>("spent"),
                "threshold":b.get::<i32,_>("threshold"),"revision":b.get::<i64,_>("revision"),
                "reached":reached(&b),"from":month,"to":ts})
            })
    } else {
        None
    };
    tx.commit().await?;

    let mut usage = Usage::default();
    let mut daily = BTreeMap::<String, Usage>::new();
    let mut workspaces = BTreeMap::<&str, Usage>::new();
    let mut instances = BTreeMap::<&str, Usage>::new();
    let mut independent = Usage::default();
    let mut details = Vec::with_capacity(rows.len());
    for span in &rows {
        let since = span.get::<f64, _>("since");
        let until = span.get::<Option<f64>, _>("until");
        let mut from = start.max(since);
        let to = end.min(until.unwrap_or(ts));
        let owner = span.get::<&str, _>("team");
        let sid = span.get::<Option<&str>, _>("sid");
        // 左闭右开区间按北京时间零点切分。卷按工作区独立归集，多个挂载者不会各计一次。
        while from < to {
            if details.len() == 10000 {
                return Err(Fault::bad("计量明细超过一万段，请缩短时段或按资源筛选"));
            }
            let boundary = (((from + OFFSET) / DAY).floor() + 1.) * DAY - OFFSET;
            let stop = to.min(boundary);
            let seconds = stop - from;
            let day = local_date(from).to_string();
            usage.add(span, seconds);
            daily.entry(day.clone()).or_default().add(span, seconds);
            workspaces.entry(owner).or_default().add(span, seconds);
            if let Some(key) = sid {
                instances.entry(key).or_default().add(span, seconds)
            } else {
                independent.add(span, seconds)
            }
            details.push(json!({"team":owner,"account":span.get::<&str,_>("account"),"sid":sid,
                "resource":span.get::<&str,_>("resource"),"kind":span.get::<&str,_>("kind"),
                "template":span.get::<Option<&str>,_>("template"),"rid":span.get::<Option<&str>,_>("rid"),
                "since":since,"until":until,"day":day,"from":from,"to":stop,"seconds":seconds,
                "cpuCount":span.get::<f64,_>("cpu"),"memoryMB":span.get::<i64,_>("memory_mb"),
                "diskSizeMB":span.get::<i64,_>("disk_mb"),"bytes":span.get::<i64,_>("bytes"),
                "estimatedCny":span.get::<f64,_>("hourly")*seconds/3600.}));
            from = stop;
        }
    }
    Ok(
        json!({"from":start,"to":end,"asOf":ts,"timezone":"Asia/Shanghai","prices":prices,
        "usage":usage,"workspaces":workspaces,"instances":instances,"independent":independent,
        "daily":daily,"details":details,"samples":samples,"budget":budget,
        "coverage":{"storageSince":storage_since,"networkBytes":null,"samplesRetentionDays":7,
        "tags":"liveSessions","basis":"configuredComputeAndVolume,retainedBytes","estimateOnly":true}}),
    )
}

pub async fn budget(c: &Call) -> Result<V> {
    let u = &c.user;
    if !u.owner() {
        return Err(Fault::denied());
    }
    check_scope(c)?;
    let b = c.body()?;
    if b.get("team").is_some_and(|v| v != &u.team)
        || b.get("account").is_some_and(|v| v != &u.account)
    {
        return Err(Fault::absent());
    }
    let amount = b["amount"]
        .as_f64()
        .filter(|n| (0.0..=1e9).contains(n))
        .ok_or_else(|| Fault::bad("预算金额范围为 0 到 10 亿元"))?;
    let threshold = int(&b["threshold"], 80, 1, 100)? as i32;
    let revision = int(&b["revision"], 0, 0, i64::MAX)?;
    let mut tx = c.st.db.begin().await?;
    // 首次保存与后续修订都需要匹配原版本，避免另一个标签页的旧草稿覆盖已提交预算。
    let saved=if revision==0 {
        sqlx::query_scalar::<_,i64>("INSERT INTO spending_budgets VALUES($1,$2,$3,1) ON CONFLICT DO NOTHING RETURNING revision")
            .bind(&u.team).bind(amount).bind(threshold).fetch_optional(&mut *tx).await?
    } else {
        sqlx::query_scalar::<_,i64>("UPDATE spending_budgets SET amount=$2,threshold=$3,revision=revision+1
            WHERE team=$1 AND revision=$4 RETURNING revision")
            .bind(&u.team).bind(amount).bind(threshold).bind(revision).fetch_optional(&mut *tx).await?
    }.ok_or_else(||Fault::conflict("预算版本已变更，请刷新后重试"))?;
    audit_tx(
        &mut tx,
        u,
        "budget.update",
        &u.team,
        &format!("月预算 {amount} 元，提醒 {threshold}%，版本 {saved}"),
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"team":u.team,"amount":amount,"threshold":threshold,"revision":saved}))
}

pub async fn evaluate(st: &Store) -> Result<()> {
    let ts = now();
    let rows = sqlx::query(MONTH)
        .bind(month_start(ts))
        .bind(ts)
        .bind(None::<&str>)
        .fetch_all(&st.db)
        .await?;
    for b in rows {
        let team = b.get::<&str, _>("team");
        let notified = b.get::<bool, _>("notified");
        let hit = reached(&b);
        if hit && !notified {
            let msg = format!(
                "本月费用试算已达到工作区预算的 {}%，仅提醒，不限制使用",
                b.get::<i32, _>("threshold")
            );
            observe::incident(st, team, "", "monthly_budget", "warning", &msg, "").await?;
        } else if !hit && notified {
            sqlx::query(
                "UPDATE incidents SET state='resolved',resolved_at=$1
                WHERE team=$2 AND reason='monthly_budget' AND resolved_at IS NULL",
            )
            .bind(ts)
            .bind(team)
            .execute(&st.db)
            .await?;
        }
    }
    Ok(())
}
