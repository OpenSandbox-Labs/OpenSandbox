//! 镜像发布后的可选初始化操作。快照与空白预热池使用各自的配额和生命周期。
use crate::{catalog, gateway::Call, model::*, prewarm};
use anyhow::{Context, ensure};
use futures_util::{StreamExt, stream};
use serde_json::{Value as V, json};
use std::fs;

pub async fn apply(c: &Call, template: &V, opts: &V) -> anyhow::Result<Option<String>> {
    super::imports::authorize(&c.user)?;
    ensure!(template["status"] == "ready", "模板尚未就绪");
    let uid = template["id"].as_str().context("缺少模板 ID")?;
    let build = template["build"].as_str().context("缺少模板版本")?;
    let idle = int(&opts["prewarm"], 0, 0, 2)?;
    let mut snapshot = None;
    if opts["snapshot"] == true {
        // 指定已试跑的版本，避免并发换版把另一个版本的初始化结果写入快照。
        let req = json!({"templateID":uid,"templateVersion":build,"timeout":180});
        let info = catalog::create(&c.st, &c.user, &req, None, &c.rid).await?;
        let sid = info["sandboxID"].as_str().context("未返回实例 ID")?;
        let saved = c
            .job(sid, "snapshot", json!({"memory":true}))
            .route(&c.st)
            .await;
        let cleanup = c.job(sid, "delete", V::Null).route(&c.st).await;
        if let Err(err) = cleanup {
            if let Ok(item) = &saved {
                crate::e2b::delete_snapshot(c, item).await?;
            }
            return Err(err.into());
        }
        snapshot = Some(saved?);
    }
    if idle > 0 {
        let request = json!({"expectedBuild":build,"minIdle":idle,"maxIdle":idle});
        if let Err(err) = prewarm::manage_body(c, uid, request, true).await {
            if let Some(item) = &snapshot {
                crate::e2b::delete_snapshot(c, item).await?;
            }
            return Err(err.into());
        }
    }
    Ok(snapshot.and_then(|v| v["id"].as_str().map(str::to_owned)))
}

// systrap 多个任务可能使用同一个地址空间，选单个视图中模板文件 RSS 最大的一份。
// 只在 Worker 读取映射，控制面不接收 PID、路径或原始地址。
fn file_pages(smaps: &str) -> (u64, u64) {
    let (mut rss, mut pss) = (0, 0);
    let mut selected = false;
    for line in smaps.lines() {
        let mut fields = line.split_whitespace();
        let Some(first) = fields.next() else { continue };
        if first.contains('-') {
            selected = fields.nth(4).is_some_and(|path| {
                [
                    "/root/usr/",
                    "/root/bin/",
                    "/root/lib/",
                    "/root/lib64/",
                    "/root/opt/",
                    "/root/.opensandbox/",
                    "/deps/",
                    "/app/",
                ]
                .iter()
                .any(|prefix| path.starts_with(prefix))
            });
        } else if selected && matches!(first, "Rss:" | "Pss:") {
            let bytes = fields
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024;
            if first == "Rss:" {
                rss += bytes
            } else {
                pss += bytes
            }
        }
    }
    (rss, pss)
}

pub fn sample(sid: &str) -> Result<V> {
    let group = crate::disk::group(sid);
    let pids = fs::read_to_string(group.join("cgroup.procs"))?;
    let (rss, pss) = pids
        .split_whitespace()
        .take(64)
        .filter_map(|pid| fs::read_to_string(format!("/proc/{pid}/smaps")).ok())
        .map(|text| file_pages(&text))
        .max_by_key(|s| s.0)
        .unwrap_or_default();
    Ok(json!({"rssBytes":rss,"pssBytes":pss}))
}

pub async fn memory(c: &Call, template: &str) -> Result<V> {
    super::imports::authorize(&c.user)?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM sessions WHERE team=$1 AND template=$2 AND state='running' ORDER BY id",
    )
    .bind(&c.user.team)
    .bind(template)
    .fetch_all(&c.st.db)
    .await?;
    let instances = ids.len();
    let mut samples = stream::iter(ids.into_iter().take(32))
        .map(|sid| async move { c.job(&sid, "memory_sharing", V::Null).route(&c.st).await })
        .buffer_unordered(4);
    let (mut sampled, mut rss, mut pss) = (0, 0_u64, 0_u64);
    while let Some(row) = samples.next().await {
        if let Ok(v) = row
            && let (Some(r), Some(p)) = (v["rssBytes"].as_u64(), v["pssBytes"].as_u64())
            && r > 0
        {
            rss += r;
            pss += p;
            sampled += 1;
        }
    }
    let shared = rss.saturating_sub(pss);
    Ok(
        json!({"instances":instances,"sampled":sampled,"rssBytes":rss,"pssBytes":pss,
        "sharedBytes":shared,"sharedRatio":(rss>0).then(|| shared as f64 /rss as f64)}),
    )
}

#[test]
fn excludes_private_work_and_anonymous_pages() {
    let fixture = "1-2 r--s 0 01:03 20 /root/usr/bin/python\nRss: 32 kB\nPss: 8 kB\n2-3 rw-p 0 00:00 0\nRss: 5 kB\n3-4 r--s 0 01:03 21 /home/user/private\nRss: 4 kB\n";
    assert_eq!(file_pages(fixture), (32768, 8192));
}
