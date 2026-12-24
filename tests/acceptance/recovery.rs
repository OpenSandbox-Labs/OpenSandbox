//! 只对脚本新建的验收命名空间注入故障，不能操作正式 API、Worker 或其他租户。
use super::*;
use crate::{
    cli, disk,
    engine::Engine,
    model::{MIB, User, now},
};
use std::{fs, time::Instant};
use tokio::time::sleep;

async fn interrupt(role: &str) -> anyhow::Result<Instant> {
    ensure!(matches!(role, "serve" | "worker") && scope().starts_with("opensandbox_test_"));
    let pid = cli::running(role).context("测试进程不在本目录")?;
    let env = fs::read(format!("/proc/{pid}/environ"))?;
    let expected = format!("OPENSANDBOX_NAMESPACE={}", scope());
    ensure!(
        env.split(|b| *b == 0).any(|s| s == expected.as_bytes()),
        "拒绝中断其他命名空间的进程"
    );
    let start = Instant::now();
    ensure!(unsafe { libc::kill(pid as i32, libc::SIGKILL) } == 0);
    for _ in 0..100 {
        // /proc/PID/exe 会先于监听套接字消失。等待内核真正回收端口，避免把退出过程误认作服务不可重启。
        let port = if role == "worker" {
            worker_port()
        } else {
            api_port()
        };
        if cli::running(role).is_none() && std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
        {
            return Ok(start);
        }
        sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("测试进程没有按期退出")
}

pub async fn run() -> anyhow::Result<()> {
    ensure!(
        scope().starts_with("opensandbox_test_")
            && scope().len() > 15
            && api_port() == 19687
            && worker_port() == 19690
    );
    let db = Store::connect(false).await?;
    let e = Engine::new()?;
    let u = Api::login(api_port(), "demo").await?;
    let v = u
        .post("/console/volumes", json!({"name":"reports","sizeMB":32}))
        .await?;
    let vid = text(&v, "id")?;
    let template = u
        .post(
            "/console/templates",
            json!({"name":"durable","readyCommand":"true"}),
        )
        .await?;
    let tid = text(&template, "id")?;
    let sid = u
        .instance(json!({"templateID":tid,"timeout":120,"idleSeconds":100,
        "volumeMounts":[{"name":vid,"path":"/mnt/reports"}]}))
        .await?;
    let path = format!("/sandboxes/{sid}");
    let pause = format!("{path}/pause");
    let wake = format!("{path}/connect");
    let inspect = format!("/console{path}");
    ensure!(
        u.cell(
            &sid,
            "counter=10; f=open('journal','w+'); f.write('A'); f.flush(); counter"
        )
        .await?
            == "10"
    );
    let start = interrupt("serve").await?;
    cli::manage("api-up").await?;
    ensure!(u.cell(&sid, "counter+=1; counter").await? == "11");
    println!(
        "PASS API 被 SIGKILL，重启后复用登录态和运行中内存 · {} ms",
        start.elapsed().as_millis()
    );
    u.patch(&path, json!({"idleSeconds":2})).await?;
    for _ in 0..80 {
        if u.get(&inspect).await?["state"] == "paused" {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    let parked = u.get(&inspect).await?;
    ensure!(
        parked["populated"] == false
            && parked["state"] == "paused"
            && !disk::mounted(&e.work(&sid))
    );
    ensure!(u.get("/console/quota").await?["usage"]["active"] == 0);
    u.patch(&path, json!({"idleSeconds":100})).await?;
    let temp = tempfile::tempdir_in(&e.root)?;
    let prior = temp.path().join("prior");
    disk::copy(&e.snapshot(&sid), &prior)?;
    u.post(&wake, json!({})).await?;
    ensure!(
        u.cell(
            &sid,
            "counter+=10; f.write('B');f.flush();open('/mnt/reports/a','w').write('kept');counter"
        )
        .await?
            == "21"
    );
    let mut attempt = db.db.acquire().await?.detach();
    let claimed: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1,0))")
        .bind(db.key(&db.node))
        .fetch_one(&mut attempt)
        .await?;
    ensure!(!claimed, "另一个进程拿到了同名节点租约");
    drop(attempt);
    println!("PASS 空闲计算归零，唤醒后写入新版本，其他连接无法取得同名节点租约");

    // 真实中断投递中的命令，以客体写入的一行日志作为副作用的独立证据。
    let task = {
        let c = u.clone();
        let tool = format!("{inspect}/tool");
        tokio::spawn(async move {
            c.post(&tool,json!({"type":"shell","code":"echo started >> operations; sleep 2; echo done >> operations"})).await
        })
    };
    let trace = e.work(&sid).join("operations");
    for _ in 0..100 {
        if trace.exists() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    ensure!(fs::read_to_string(&trace)? == "started\n");
    interrupt("worker").await?;
    ensure!(task.await?.is_err());
    cli::manage("worker-up").await?;
    ensure!(u.cell(&sid, "counter").await? == "21");
    let events = u.get("/console/events").await?;
    ensure!(
        events
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["action"] == "outcome_unknown" && r["sid"] == sid)
    );
    sleep(Duration::from_millis(2100)).await;
    ensure!(
        fs::read_to_string(&trace)?
            .lines()
            .filter(|l| *l == "started")
            .count()
            == 1
    );
    println!("PASS 工具执行中强制退出 Worker，保留健康实例，未知结果可查且未重放副作用");
    interrupt("worker").await?;
    sqlx::query("UPDATE nodes SET heartbeat=$1 WHERE id=$2")
        .bind(now() - 45.)
        .bind(&db.node)
        .execute(&db.db)
        .await?;
    let metrics = http()
        .get("http://127.0.0.1:19691/metrics")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let age = metrics
        .lines()
        .find(|line| line.starts_with("opensandbox_node_heartbeat_age_seconds{"))
        .context("缺少节点心跳")?;
    ensure!(age.split_whitespace().last().unwrap().parse::<f64>()? > 44.);
    ensure!(
        !metrics
            .lines()
            .any(|line| line.starts_with("opensandbox_pool_actual{"))
    );
    println!("PASS 模拟节点心跳超时仍可抓取实际 exporter 的心跳指标，无缺样伪零值");
    // 固定复现难以靠时序撞中的落盘边界。此时 API 仍在，但没有执行器能改变实例。
    let mut s = db.get("demo", &sid).await?;
    disk::copy(&prior, &e.snapshot(&sid))?;
    db.save(&mut s, "pausing", "checkpoint_begin", "test", 0)
        .await?;
    db.update(
        "demo",
        "volume",
        &vid,
        json!({"sizeMB":48,"status":"resizing","targetMB":48,"priorMB":32,"resizeID":"test"}),
    )
    .await?;
    disk::remount(&e.volume(&vid).join("disk"), 48)?;
    let mut tx = db.db.begin().await?;
    let actor = User {
        team: "demo".into(),
        account: "acct-demo".into(),
        ..Default::default()
    };
    Store::add(
        &mut tx,
        &actor,
        "snapshot",
        "snap-unfinished",
        "unfinished:default",
        json!({
        "status":"creating","source":sid,"node":db.node}),
    )
    .await?;
    fs::create_dir(e.named("snap-unfinished"))?;
    fs::write(e.named("snap-unfinished").join("partial"), b"partial")?;
    sqlx::query("UPDATE objects SET updated=$2,data=data||jsonb_build_object('status','building','build','test','_fallback',data)
        WHERE id=$1").bind(&tid).bind(now()-310.).execute(&mut *tx).await?;
    tx.commit().await?;
    let start = Instant::now();
    cli::manage("worker-up").await?;
    let state = u
        .cell(
            &sid,
            "f.write('C');f.flush();(counter,open('journal').read(),open('/mnt/reports/a').read())",
        )
        .await?;
    ensure!(state == "(21, 'ABC', 'kept')", "接管后状态不一致");
    println!(
        "PASS Worker 被 SIGKILL，新一代内存、打开的文件和存储卷保留，旧快照未覆盖 · {} ms",
        start.elapsed().as_millis()
    );
    for _ in 0..100 {
        if db
            .item("demo", "snapshot", "snap-unfinished")
            .await
            .is_err()
            && db.item("demo", "template", &tid).await?["status"] == "ready"
        {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    let volume = db.item("demo", "volume", &vid).await?;
    let tpl = db.item("demo", "template", &tid).await?;
    ensure!(
        volume["status"] == "ready"
            && volume["sizeMB"] == 48
            && disk::space(&e.volume(&vid).join("disk"))?.0 == 48 * MIB
    );
    ensure!(
        tpl["status"] == "ready"
            && tpl["build"] == template["build"]
            && tpl["history"][0]["status"] == "failed"
    );
    ensure!(
        !e.named("snap-unfinished").exists()
            && u.get("/console/quota").await?["usage"]["snapshots"] == 0
    );
    println!("PASS 注入中断状态后，卷变配对账、模板回退、未发布快照和配额回收");

    u.post(&pause, json!({})).await?;
    let data = e.snapshot(&sid).join("work.enc");
    let sealed = fs::read(&data)?;
    ensure!(!e.snapshot(&sid).join("files").exists());
    fs::write(&data, &sealed[..sealed.len() - 1])?;
    u.expect(Method::POST, &wake, json!({}), 503).await?;
    ensure!(u.get(&inspect).await?["state"] == "paused" && !disk::populated(&sid));
    fs::write(&data, sealed)?;
    let resumed = u.cell(&sid, "(counter,open('journal').read())").await?;
    ensure!(resumed == "(21, 'ABC')");
    println!("PASS 破坏快照后拒绝恢复，修复内容后从原恢复点继续");
    // 运行时实际挂载、卸载两轮。第一次回写留下完整版本，模拟第二次复制中只写入了半卷。
    ensure!(
        u.cell(&sid, "open('/mnt/reports/b','w').write('also-kept')")
            .await?
            == "9"
    );
    u.post(&pause, json!({})).await?;
    cli::manage("worker-down").await?;
    let root = e.volume(&vid);
    let disk_path = root.join("disk");
    ensure!(fs::read(root.join("saved/b"))? == b"also-kept");
    let missing = temp.path().join("offline");
    fs::rename(&root, &missing)?;
    cli::manage("worker-up").await?;
    u.expect(Method::POST, &wake, json!({}), 409).await?;
    ensure!(!root.exists() && u.get(&inspect).await?["state"] == "paused");
    // 模拟升级前未记录首挂标记的卷，恢复请求同样不能当成新卷处理。
    sqlx::query("UPDATE objects SET data=data-'_initialized' WHERE kind='volume' AND id=$1")
        .bind(&vid)
        .execute(&db.db)
        .await?;
    u.expect(Method::POST, &wake, json!({}), 409).await?;
    ensure!(!root.exists() && u.get(&inspect).await?["state"] == "paused");
    cli::manage("worker-down").await?;
    fs::rename(&missing, &root)?;
    println!("PASS 挂载卷数据缺失时拒绝恢复，不创建同名空目录，保留原检查点");
    disk::atomic(&root.join("loading"), &json!(true))?;
    disk::mount(&disk_path, 48)?;
    fs::write(disk_path.join("a"), b"incomplete")?;
    cli::manage("worker-up").await?;
    ensure!(
        u.cell(
            &sid,
            "(open('/mnt/reports/a').read(),open('/mnt/reports/b').read())"
        )
        .await?
            == "('kept', 'also-kept')"
    );
    u.post(&pause, json!({})).await?;
    cli::manage("worker-down").await?;
    ensure!(
        fs::read(root.join("saved/a"))? == b"kept"
            && fs::read(root.join("saved/b"))? == b"also-kept"
    );
    cli::manage("worker-up").await?;
    println!("PASS 半加载存储卷不会覆盖已验证的完整版本，再挂载、回刷后两个文件一致");
    u.delete(&path).await?;
    u.delete(&format!("/console/templates/{tid}")).await?;
    let bad = u
        .post(
            "/console/templates",
            json!({"name":"trial","startCommand":"echo dirty > /mnt/reports/a",
        "readyCommand":"test -d /missing","volumeMounts":[{"name":vid,"path":"/mnt/reports"}]}),
        )
        .await?;
    ensure!(bad["status"] == "failed" && u.get("/console/quota").await?["usage"]["sessions"] == 0);
    u.delete(&format!("/console/templates/{}", text(&bad, "id")?))
        .await?;
    let test = u
        .instance(json!({"volumeMounts":[{"name":vid,"path":"/mnt/reports"}]}))
        .await?;
    ensure!(u.cell(&test, "open('/mnt/reports/a').read()").await? == "'kept'");
    u.delete(&format!("/sandboxes/{test}")).await?;
    u.delete(&format!("/console/volumes/{vid}")).await?;
    println!("PASS 模板探针失败不会占用会话数或改写客户卷");
    // 模拟检查点中断后保留的调查状态。到期后清理磁盘并归还配额，不永久停在待回收队列。
    let interrupted = u.instance(json!({})).await?;
    u.post(&format!("/sandboxes/{interrupted}/pause"), json!({}))
        .await?;
    let mut row = db.get("demo", &interrupted).await?;
    ensure!(e.snapshot(&interrupted).exists());
    row.expires = now() - 1.;
    db.save(&mut row, "interrupted", "capture_interrupted", "fixture", 0)
        .await?;
    for _ in 0..60 {
        if u.get("/console/quota").await?["usage"]["sessions"] == 0 {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    ensure!(!e.snapshot(&interrupted).exists());
    println!("PASS 注入已过保留期的中断实例，清理检查点并归还配额");
    ensure!(u.get("/console/quota").await?["usage"]["sessions"] == 0 && !disk::populated(&sid));
    Ok(())
}
