//! 布局记录属于开启录制的登录会话。录制绑定单次接管，归还后只能重新接管查看，不能隐式续录。
use crate::{model::*, worker::Worker};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::collections::VecDeque;

#[derive(Serialize, Deserialize)]
pub(super) struct Layout {
    owner: String,
    control: String,
    expires: i64,
    skipped: u32,
    frames: VecDeque<V>,
}

fn millis() -> i64 {
    (now() * 1000.) as i64
}

impl Layout {
    pub(super) fn status(&self, proof: &str) -> V {
        json!({"recording":self.control==proof,"expiresAt":self.expires,"skipped":self.skipped,"count":self.frames.len()})
    }

    async fn save(&self, w: &Worker, sid: &str) -> Result<()> {
        // 仅用带绝对过期时间的 Redis 键，不写工作盘、检查点或日志。追加与查看均不延长保留时间。
        redis::pipe()
            .atomic()
            .set(w.layout_key(sid), serde_json::to_vec(self)?)
            .ignore()
            .pexpire_at(w.layout_key(sid), self.expires)
            .ignore()
            .query_async::<()>(&mut w.st.redis.clone())
            .await?;
        Ok(())
    }

    async fn sample(&mut self, w: &Worker, sid: &str, proof: &str, action: &str) -> Result<()> {
        if self.control != proof || self.expires <= millis() {
            return Err(Fault::conflict("布局录制已结束"));
        }
        let id = sid.to_string();
        let raw = w
            .io(move |e| {
                e.rpc(
                    &id,
                    &json!({"op":"browser","action":"captureLayout","seconds":4}),
                )
            })
            .await;
        let mut rc = w.st.redis.clone();
        let held: Option<String> = rc.get(w.st.key(&format!("browser:control:{sid}"))).await?;
        if held.as_deref() != Some(proof) || self.expires <= millis() {
            return Err(Fault::conflict("控制权或布局录制已过期"));
        }
        // 只复制白名单字段。最多 32 张布局 PNG，每张编码后至多 32 KiB，采集失败只记跳帧数。
        let frame = raw.ok().map(|mut v| v["frame"].take()).unwrap_or(V::Null);
        if let Some(data) = frame["data"]
            .as_str()
            .filter(|s| s.starts_with("iVBORw0KGgo") && s.len() <= 32768)
            && let Some(width) = frame["width"].as_u64().filter(|n| (1..=640).contains(n))
            && let Some(height) = frame["height"].as_u64().filter(|n| (1..=480).contains(n))
        {
            if self.frames.len() == 32 {
                self.frames.pop_front();
            }
            self.frames.push_back(
                json!({"time":millis(),"action":action,"width":width,"height":height,"data":data}),
            );
        } else {
            self.skipped += 1;
        }
        self.save(w, sid).await
    }
}

impl Worker {
    pub(super) fn layout_key(&self, sid: &str) -> String {
        self.st.key(&format!("browser:layout:{sid}"))
    }

    pub(super) async fn layout(&self, sid: &str, owner: &str) -> Result<Option<Layout>> {
        let value: Option<Vec<u8>> = self.st.redis.clone().get(self.layout_key(sid)).await?;
        let Some(raw) = value else { return Ok(None) };
        let store: Layout = serde_json::from_slice(&raw)?;
        Ok((store.expires > millis() && store.owner == owner).then_some(store))
    }

    pub(super) async fn layout_action(
        &self,
        sid: &str,
        owner: &str,
        proof: &str,
        req: &V,
    ) -> Result<V> {
        if req["action"] == "clearFrames" {
            self.st
                .redis
                .clone()
                .del::<_, ()>(&self.layout_key(sid))
                .await?;
            return Ok(json!({"count":0,"recording":false}));
        }
        let begin = req["action"] == "layout" && req["enabled"] == true;
        let mut layout = if begin {
            Layout {
                owner: owner.to_string(),
                control: proof.to_string(),
                expires: millis() + req["ttl"].as_i64().unwrap() * 1000,
                skipped: 0,
                frames: VecDeque::new(),
            }
        } else {
            self.layout(sid, owner)
                .await?
                .ok_or_else(|| Fault::new(404, "layout_expired", "当前会话没有可用的布局回放"))?
        };
        if req["action"] == "frames" {
            let mut data = layout.status(proof);
            data["frames"] = json!(layout.frames);
            return Ok(data);
        }
        if req["action"] == "layout" && !begin {
            layout.control.clear();
            layout.save(self, sid).await?;
        } else {
            layout
                .sample(self, sid, proof, if begin { "layout" } else { "sample" })
                .await?;
        }
        Ok(layout.status(proof))
    }

    pub(super) async fn after_action(&self, sid: &str, owner: &str, proof: &str, action: &str) {
        // 用户动作已提交。附加采样即使被跳过，也不能让调用者误以为应重试点击或提交。
        if let Ok(Some(mut layout)) = self.layout(sid, owner).await
            && layout.control == proof
        {
            let _ = layout.sample(self, sid, proof, action).await;
        }
    }

    pub(crate) async fn clear_browser_state(&self, sid: &str) -> Result<()> {
        let keys = [
            self.layout_key(sid),
            self.st.key(&format!("browser:view:{sid}")),
            self.st.key(&format!("browser:control:{sid}")),
        ];
        self.st.redis.clone().del::<_, ()>(&keys).await?;
        Ok(())
    }
}
