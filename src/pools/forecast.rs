//! 沿用 Exporter 的水位历史，按最紧张的资源预测等规格节点需求。
use super::*;

pub fn plan(row: &V, history: &[(f64, V)], t: f64) -> V {
    let n = num(row, "onlineNodes");
    let threshold = num(row, "threshold");
    if n < 1. || threshold <= 0. {
        return V::Null;
    }
    let mut peak = 0_f64;
    let mut projected = json!({});
    let mut savings = json!({});
    for k in ["active", "cpuCount", "memoryMB", "diskSizeMB"] {
        let current = num(&row["allocated"], k);
        let capacity = num(&row["capacity"], k);
        if capacity <= 0. {
            return V::Null;
        }
        // 只外推最近五分钟的正增长，下降需等历史峰值退出窗口后再缩。
        let growth = history
            .first()
            .filter(|(ts, _)| t - ts >= 60.)
            .map_or(0., |(ts, v)| {
                (current - num(v, k)).max(0.) * 300. / (t - ts)
            });
        let demand = history
            .iter()
            .map(|(_, v)| num(v, k))
            .fold(current + growth, f64::max);
        projected[k] = json!(demand);
        peak = peak.max(demand / capacity);
        let (metric, unit) = match k {
            "cpuCount" => (k, 1.),
            "memoryMB" => ("memoryBytes", MIB as f64),
            "diskSizeMB" => ("diskBytes", MIB as f64),
            _ => continue,
        };
        // 实测与预留差值只表示瞬时闲置，不换算为账单折扣。
        savings[k] = json!(
            row["actual"][metric]
                .as_f64()
                .map(|x| (current - x / unit).max(0.))
        );
    }
    let desired = (n * peak / threshold).ceil().max(1.);
    let stable = history.len() >= 10
        && history.first().is_some_and(|(ts, _)| t - ts >= 240.)
        && history.last().is_some_and(|(ts, _)| t - ts <= 45.);
    let action = if desired > n {
        "expand"
    } else if desired < n && stable {
        "consolidate"
    } else {
        "hold"
    };
    json!({"action":action,"desiredWorkers":desired as u64,"horizonSeconds":300,"projected":projected,"unusedReservation":savings,"samples":history.len()})
}

pub async fn dispatch(st: &Store, row: &V) -> Result<()> {
    let Ok(url) = std::env::var("OPENSANDBOX_WORKER_PROVIDER_URL") else {
        return Ok(());
    };
    let plan = &row["forecast"];
    if row["execution"] != "local"
        || row["mode"] != "ready"
        || row["fresh"] != true
        || row["probe"]["connected"] != true
        || !matches!(plan["action"].as_str(), Some("expand" | "consolidate"))
    {
        return Ok(());
    }
    let pool = row["id"].as_str().unwrap();
    let mut candidate = None;
    if plan["action"] == "consolidate" {
        // 不对可接单节点发释放指令，提供方仍需在执行前复核节点实例和排空状态。
        candidate=sqlx::query_scalar::<_,String>("SELECT n.id FROM nodes n WHERE n.pool=$1 AND n.mode='draining' AND n.heartbeat>$2
          AND NOT EXISTS(SELECT FROM sessions s WHERE s.node=n.id AND s.state<>'deleted')
          AND NOT EXISTS(SELECT FROM objects o WHERE o.data->>'node'=n.id AND o.kind IN ('volume','snapshot'))
          ORDER BY n.id LIMIT 1").bind(pool).bind(now()-15.).fetch_optional(&st.db).await?;
        if candidate.is_none() {
            return Ok(());
        }
    }
    // 多 Exporter 由数据库竞争一次发送权，失败后冷却再按最新需求重算。
    let ts = now();
    let operation = json!({"action":plan["action"],"desiredWorkers":plan["desiredWorkers"],"releaseCandidate":candidate,"status":"pending","requestedAt":ts});
    if sqlx::query("INSERT INTO worker_scale_requests(pool,ts,operation) VALUES($1,$2,$3) ON CONFLICT(pool) DO UPDATE SET ts=excluded.ts,operation=excluded.operation WHERE worker_scale_requests.ts<$2-300")
        .bind(pool).bind(ts).bind(operation).execute(&st.db).await?.rows_affected()==0{return Ok(())}
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| Fault::worker("扩缩容客户端初始化失败"))?;
    let mut req=client.post(url).json(&json!({"pool":pool,"requestedAt":ts,"forecast":plan,"releaseCandidate":candidate,"onlineWorkers":row["onlineNodes"]}));
    if let Ok(token) = std::env::var("OPENSANDBOX_WORKER_PROVIDER_TOKEN") {
        req = req.bearer_auth(token)
    }
    let accepted = req.send().await.is_ok_and(|r| r.status().is_success());
    sqlx::query("UPDATE worker_scale_requests SET operation=operation || jsonb_build_object('status',$3::text) WHERE pool=$1 AND ts=$2")
        .bind(pool).bind(ts).bind(if accepted{"accepted"}else{"unconfirmed"}).execute(&st.db).await?;
    if !accepted {
        return Err(Fault::worker("扩缩容提供方未确认请求"));
    }
    Ok(())
}

// 仅管理员查询时汇总已结算计算段，避免把全量账单扫描引入调度和心跳。
pub async fn admin_overview(st: &Store) -> Result<Vec<V>> {
    let mut rows = overview(st).await?;
    pressure::events(st, &mut rows).await?;
    let details:Vec<(String,Option<V>,Option<V>)>=sqlx::query_as(
        "WITH savings AS (
           SELECT scale_pool,jsonb_build_object('since',min(since),'until',max(until),'intervals',count(*),
             'cpuHours',sum(greatest(until-since,0)*greatest(ceiling_cpu-cpu,0))/3600,
             'memoryGiBHours',sum(greatest(until-since,0)*greatest(ceiling_memory_mb-memory_mb,0))/3686400) AS totals
           FROM usage_intervals WHERE scale_pool IS NOT NULL AND phase='running'
             AND ceiling_cpu IS NOT NULL AND ceiling_memory_mb IS NOT NULL GROUP BY scale_pool)
         SELECT p.id,r.operation,s.totals FROM pools p LEFT JOIN worker_scale_requests r ON r.pool=p.id
         LEFT JOIN savings s ON s.scale_pool=p.id"
    ).fetch_all(&st.db).await?;
    for (pool, operation, savings) in details {
        if let Some(row) = rows.iter_mut().find(|r| r["id"] == pool) {
            row["lastScaleRequest"] = json!(operation);
            row["settledSavings"] = json!(savings);
        }
    }
    Ok(rows)
}
