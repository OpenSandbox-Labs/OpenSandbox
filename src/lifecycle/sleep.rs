//! 只在 Worker 已持有实例锁时判断空闲，避免新调用和流在检查后插入。
use super::*;

impl Worker {
    pub(crate) async fn idle_for_pressure(&self, s: &Session) -> Result<bool> {
        if s.state != "running" || s.cfg.trial || s.cfg.warm.is_some() || s.node != self.st.node {
            return Ok(false);
        }
        // 压力迁移比用户空闲规则更保守，不能因关闭后台保护而打断运行中的作业。
        Ok(!self.sleep_blocked(s, true).await? && s.deadline > now() && !s.lifetime_ended())
    }

    pub(super) async fn sleep_blocked(&self, s: &Session, protect: bool) -> Result<bool> {
        if s.inflight || self.streams.active(&s.id).await {
            return Ok(true);
        }
        if s.light_sleep {
            return Ok(false);
        }
        let id = s.id.clone();
        let status =
            Self::guest_result(self.io(move |e| e.rpc(&id, &json!({"op":"busy"}))).await?)?;
        // 即使允许冻结后台任务，也要保护代码单元、终端前台作业和无法识别的旧版响应。
        Ok(status["busy"] != false
            && (protect
                || status["code"] != false
                || !status["jobs"].as_array().is_some_and(|jobs| {
                    !jobs.is_empty() && jobs.iter().all(|job| job["kind"] == "background")
                })))
    }

    pub(super) async fn defer_light(&self, s: &Session) -> Result<bool> {
        let threshold = s.last + s.cfg.light_idle as f64;
        if now() >= threshold + 5. {
            return Ok(false);
        }
        // 只配对本实例近期的自动浅停和紧随其后的唤醒。扣除唤醒本身的耗时，
        // 多次冻结后几乎立刻被唤醒才给一次短宽限。高压力时按原阈值冻结。
        let grace: f64 = sqlx::query_scalar(
            "WITH recent AS (
                SELECT ts,action,rid,ms FROM events WHERE team=$1 AND sid=$2 AND ts>$3
                AND action IN ('light_sleep','light_wake','checkpoint_begin')
                ORDER BY ts DESC LIMIT 12
            ), pairs AS (
                SELECT *,lag(action) OVER w AS prior,lag(ts) OVER w AS since,
                    lag(ms) OVER w AS freeze_ms,lag(rid) OVER w AS source
                FROM recent WINDOW w AS (ORDER BY ts)
            )
            SELECT CASE WHEN count(*)>=2 AND
                percentile_disc(0.5) WITHIN GROUP (ORDER BY (ts-since)*1000-ms)
                <= greatest(1000,4*avg(ms+freeze_ms))
                THEN least(5.,2.+avg(ms+freeze_ms)/1000.) ELSE 0 END::float8
            FROM pairs WHERE action='light_wake' AND prior='light_sleep' AND source='timer'
              AND EXISTS (SELECT 1 FROM nodes WHERE id=$4 AND heartbeat>$5
                AND health->'memoryPressure'->>'stage'='normal')",
        )
        .bind(&s.team)
        .bind(&s.id)
        .bind(now() - 3600.)
        .bind(&s.node)
        .bind(now() - 15.)
        .fetch_one(&self.st.db)
        .await?;
        Ok(now() < threshold + grace)
    }
}
