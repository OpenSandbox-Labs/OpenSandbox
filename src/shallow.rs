//! 浅休眠不创建检查点。调用者持有同一把实例锁，后台轮询和其他副本不能跨过切换窗口。
use super::*;

impl Worker {
    pub(super) async fn apply_light(&self, sid: &str, sleep: bool) -> Result<()> {
        let id = sid.to_owned();
        self.io(move |e| {
            if sleep {
                e.freeze(&id)?;
            } else {
                e.unfreeze(&id)?;
            }
            if e.is_paused(&id)? != sleep {
                return Err(Fault::worker("运行时尚未确认休眠状态，请重试"));
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn switch_light(
        &self,
        s: &mut Session,
        sleep: bool,
        timeout: Option<u64>,
        rid: &str,
    ) -> Result<()> {
        if s.state != "running" || s.inflight {
            return Err(Fault::conflict("请先确认实例正在运行且未执行调用"));
        }
        let start = Instant::now();
        if sleep {
            // 外部连接不随客体一同冻结。关闭在途流，避免唤醒后交付已过期的请求。
            self.streams.close(&s.id, None).await;
        }
        if s.light_sleep == sleep {
            return self.apply_light(&s.id, sleep).await;
        }
        let result = async {
            let id = s.id.clone();
            self.io(move |e| e.transition_light(&id, sleep)).await?;
            s.light_sleep = sleep;
            s.changed = now();
            if !sleep {
                s.last = s.changed;
                if let Some(seconds) = timeout {
                    s.deadline = s.deadline.max(s.last + seconds as f64);
                }
            }
            let action = if sleep { "light_sleep" } else { "light_wake" };
            self.st
                .save(s, "running", action, rid, elapsed(start))
                .await
        }
        .await;
        if result.is_err() {
            // 超时后以持久状态纠偏。暂时无法查库时回到切换前的状态，重试也不会重放业务命令。
            let rollback = match self.st.get(&s.team, &s.id).await {
                Ok(saved) if saved.state == "running" => saved.light_sleep,
                Ok(_) => return result,
                Err(_) => !sleep,
            };
            self.apply_light(&s.id, rollback).await?;
        }
        result
    }
}
