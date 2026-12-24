//! 多个 API 副本共享值班时间线和投递队列。只对部署时指定的回环接收器发送事件编号和严重性。
use crate::{gateway::Call, model::*, store::*};
use serde_json::{Value as V, json};
use std::time::Duration;

pub async fn detail(c: &Call, uid: &str) -> Result<V> {
    let mut result:V=sqlx::query_scalar("SELECT jsonb_build_object(
        'incident',to_jsonb(i),
        'changes',coalesce((SELECT jsonb_agg(jsonb_build_object('ts',a.ts,'actor',a.actor,'action',a.action,
            'reason',CASE WHEN a.team='' THEN a.detail ELSE '' END,'rid',a.rid) ORDER BY a.seq)
            FROM audit a WHERE a.target=i.id AND a.action LIKE 'alert.%'),'[]'::jsonb),
        'deliveries',coalesce((SELECT jsonb_agg(to_jsonb(d) ORDER BY d.next_try)
            FROM oncall_delivery d WHERE d.incident=i.id),'[]'::jsonb))
        FROM incidents i WHERE i.id=$1").bind(uid).fetch_one(&c.st.db).await?;
    result["deliveryEnabled"] = json!(port("OPENSANDBOX_ONCALL_PORT", 0) > 0);
    Ok(result)
}

pub async fn run(st: Store) {
    let receiver = port("OPENSANDBOX_ONCALL_PORT", 0);
    let escalate = env_or("OPENSANDBOX_ESCALATE_SECONDS", "900")
        .parse::<u32>()
        .unwrap_or(900)
        .max(5);
    loop {
        if let Err(e) = tick(&st, receiver, escalate).await {
            tracing::warn!(reason = e.reason, "on-call queue unavailable");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn tick(st: &Store, receiver: u16, escalate: u32) -> Result<()> {
    let ts = now();
    // 即便唯一 Worker 离线，API 仍能解除过期静默并升级未认领告警。
    for (event, cutoff, condition, change) in [
        (
            "alert.expired",
            ts,
            "state='muted' AND muted_until<=$2",
            "state=CASE WHEN assignee IS NULL THEN 'open' ELSE 'acknowledged' END,muted_until=NULL",
        ),
        (
            "alert.escalated",
            ts - escalate as f64,
            "state='open' AND first_at<=$2 AND escalated_at IS NULL",
            "escalated_at=$1",
        ),
    ] {
        sqlx::query(&format!(
            "WITH affected AS (UPDATE incidents SET {change},revision=revision+1
            WHERE resolved_at IS NULL AND {condition} RETURNING id)
            INSERT INTO audit(ts,team,actor,action,target,detail,rid)
            SELECT $1,'','system',$3,id,'','' FROM affected"
        ))
        .bind(ts)
        .bind(cutoff)
        .bind(event)
        .execute(&st.db)
        .await?;
    }
    if receiver == 0 {
        return Ok(());
    }
    // 同一次故障只生成一次首报、升级和恢复。重复采样增加命中数，不增加通知次数。
    sqlx::query("INSERT INTO oncall_delivery(incident,kind)
        SELECT id,'firing' FROM incidents WHERE state='open' AND resolved_at IS NULL
        UNION ALL SELECT i.id,CASE WHEN i.resolved_at IS NOT NULL THEN 'resolved' ELSE 'escalated' END
        FROM incidents i JOIN oncall_delivery d ON d.incident=i.id AND d.kind='firing' AND d.delivered IS NOT NULL
        WHERE i.resolved_at IS NOT NULL OR (i.state='open' AND i.escalated_at IS NOT NULL)
        ON CONFLICT DO NOTHING").execute(&st.db).await?;
    for _ in 0..8 {
        // 先用短租约认领，释放数据库锁后再调接收器。副本退出可重试，接收器按同一事件键去重。
        let row:Option<(String,String,String,i32)>=sqlx::query_as("WITH due AS (
            SELECT d.incident,d.kind,i.severity FROM oncall_delivery d JOIN incidents i ON i.id=d.incident
            WHERE d.delivered IS NULL AND d.next_try<=$1 AND (d.kind='resolved'
                OR (i.state='open' AND i.resolved_at IS NULL))
            ORDER BY d.next_try,d.incident FOR UPDATE OF d SKIP LOCKED LIMIT 1)
            UPDATE oncall_delivery d SET next_try=$1+10::float8,attempts=d.attempts+1 FROM due
            WHERE d.incident=due.incident AND d.kind=due.kind RETURNING d.incident,d.kind,due.severity,d.attempts")
            .bind(ts).fetch_optional(&st.db).await?;
        let Some((incident, kind, severity, attempt)) = row else {
            break;
        };
        let status = st
            .http
            .post(format!("{}/opensandbox/oncall", url(receiver)))
            .header("idempotency-key", format!("{incident}.{kind}"))
            .timeout(Duration::from_secs(1))
            .json(&json!({"id":incident,"kind":kind,"severity":severity}))
            .send()
            .await
            .map_or(0, |r| r.status().as_u16() as i32);
        let delivered = (200..300).contains(&status).then(now);
        sqlx::query(
            "UPDATE oncall_delivery SET status=$3,delivered=$4,next_try=$5
            WHERE incident=$1 AND kind=$2 AND attempts=$6",
        )
        .bind(&incident)
        .bind(&kind)
        .bind(status)
        .bind(delivered)
        .bind(now() + 2f64.powi(attempt.min(9)).min(300.))
        .bind(attempt)
        .execute(&st.db)
        .await?;
    }
    Ok(())
}
