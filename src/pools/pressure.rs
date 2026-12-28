use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Policy {
    pub mode: String,
    pub trigger_percent: u32,
    pub stop_percent: u32,
    pub max_concurrent: u32,
    pub cooldown_seconds: u32,
    pub pause_on_no_target: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: "auto".into(),
            trigger_percent: 85,
            stop_percent: 75,
            max_concurrent: 1,
            cooldown_seconds: 300,
            pause_on_no_target: true,
        }
    }
}

impl Policy {
    pub(crate) fn validate(&self) -> Result<()> {
        if !matches!(self.mode.as_str(), "auto" | "observe" | "off")
            || self.stop_percent < 50
            || self.stop_percent >= self.trigger_percent
            || !(70..=90).contains(&self.trigger_percent)
            || !(1..=16).contains(&self.max_concurrent)
            || self.cooldown_seconds > 86400
        {
            return Err(Fault::bad(
                "压力策略需满足 50 ≤ 解除水位 < 触发水位，触发水位 70–90，并发 1–16，冷却 0–86400 秒，模式 auto、observe 或 off",
            ));
        }
        Ok(())
    }

    // 在锁内合并本次提交的字段，避免修改一个阈值时重置其他管理员已设置的限制。
    pub(super) fn merge(mut current: V, patch: Option<&V>) -> Result<V> {
        if let Some(value) = patch {
            let fields = value
                .as_object()
                .ok_or_else(|| Fault::bad("压力策略须为对象"))?;
            for (key, field) in fields {
                current[key] = field.clone();
            }
        }
        let policy: Policy =
            serde_json::from_value(current).map_err(|_| Fault::bad("压力策略字段或类型无效"))?;
        policy.validate()?;
        Ok(json!(policy))
    }
}

// 事件包含跨工作区的会话 ID，只在管理端读取。净释放量取全天事件，不能仅累加展示的最近十条。
pub(super) async fn events(st: &Store, rows: &mut [V]) -> Result<()> {
    let records: Vec<(String, V, Option<i64>)> = sqlx::query_as(
        "SELECT n.id, COALESCE((
             SELECT jsonb_agg(jsonb_build_object('ts',ts,'sid',sid,'action',action,'result',result,
                 'reason',reason,'target',target,'durationMs',duration_ms,'reclaimedBytes',reclaimed_bytes)
                 ORDER BY ts DESC)
             FROM (SELECT * FROM pressure_events WHERE node=n.id ORDER BY ts DESC LIMIT 10) recent
         ),'[]'::jsonb),
         (SELECT sum(reclaimed_bytes)::bigint FROM pressure_events WHERE node=n.id AND ts >= $1)
         FROM nodes n",
    )
    .bind(now() - 86400.)
    .fetch_all(&st.db)
    .await?;
    let mut by_node: std::collections::HashMap<_, _> = records
        .into_iter()
        .map(|(id, events, reclaimed)| (id, (events, reclaimed)))
        .collect();
    for node in rows
        .iter_mut()
        .flat_map(|row| row["nodes"].as_array_mut().unwrap())
    {
        if let Some((events, reclaimed)) = by_node.remove(node["id"].as_str().unwrap()) {
            node["pressureEvents"] = events;
            node["reclaimedBytes"] = json!(reclaimed);
        }
    }
    Ok(())
}
