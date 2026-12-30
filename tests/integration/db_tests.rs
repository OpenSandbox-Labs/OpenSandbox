#[path = "billing.rs"]
mod billing;
use super::{model::*, quota, scheduler, store::*};
use serde_json::{Value as V, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_replicas_share_quota_and_review_once() -> anyhow::Result<()> {
    // 仅在敞明的独立测试 schema 运行，绝不在已有租户中插入测试节点。
    assert!(
        scope().starts_with("opensandbox_test_"),
        "请用 ./opensandbox test 启动隔离环境"
    );
    let a = Store::connect(false).await?;
    // 运行中的 Worker 查询占有读锁。同版副本应能并行上线，不应再对 sessions 申请排他锁。
    let mut reader = a.db.begin().await?;
    sqlx::query("SELECT id FROM sessions LIMIT 0")
        .execute(&mut *reader)
        .await?;
    let (b, other) = tokio::try_join!(Store::connect(false), Store::connect(true))?;
    reader.rollback().await?;
    drop(other);
    sqlx::query("UPDATE pools SET checked=extract(epoch FROM now()),probe=jsonb_build_object('connected',true) WHERE id='pool-local'").execute(&a.db).await?;
    let user = User {
        account: "acct-demo".into(),
        team: "demo".into(),
        actor: "demo".into(),
        ..Default::default()
    };
    sqlx::query("INSERT INTO teams VALUES('second','acct-demo','Team 2','performance',true,$1)")
        .bind(now())
        .execute(&a.db)
        .await?;
    let health = json!({"storageFree":64_u64<<30,"memoryAvailable":8_u64<<30,
        "placement":{"profile":crate::placement::profile(),"ready":true,"images":["test"],
            "privateImages":[format!("{}/private",crate::distribution::scope("demo"))]}});
    sqlx::query("INSERT INTO nodes(id,port,instance,image,heartbeat,limits,health) VALUES('unit',1,'test','test',$1,$2,$3)")
        .bind(now()).bind(scheduler::node_limits()).bind(&health).execute(&a.db).await?;
    // 节点仍在发送心跳时，运行时损坏、地域不一致和内存不足同样不能触发资源分配。
    let mut broken = health.clone();
    broken["placement"]["ready"] = json!(false);
    let mut mismatch = health.clone();
    mismatch["placement"]["profile"]["region"] = json!("another-region");
    let mut pressure = health.clone();
    pressure["memoryAvailable"] = json!(1024);
    for (sample, state) in [
        (broken, "unavailable"),
        (mismatch, "unavailable"),
        (pressure, "saturated"),
    ] {
        sqlx::query("UPDATE nodes SET health=$1 WHERE id='unit'")
            .bind(sample)
            .execute(&a.db)
            .await?;
        assert_eq!(crate::pools::overview(&a).await?[0]["admission"], state);
        let mut tx = a.db.begin().await?;
        let result = scheduler::reserve(
            &mut tx,
            (&user.account, &user.team),
            Shape::default(),
            scheduler::Change::Create,
            "",
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.err().unwrap().reason, "capacity");
        tx.commit().await?;
    }
    sqlx::query("UPDATE nodes SET health=$1 WHERE id='unit'")
        .bind(&health)
        .execute(&a.db)
        .await?;
    let mut tx = a.db.begin().await?;
    crate::placement::cached(&mut tx, "unit", "demo", "test").await?;
    crate::placement::cached(&mut tx, "unit", "second", "test").await?;
    crate::placement::cached(&mut tx, "unit", "demo", "private").await?;
    // 另一个工作区即便知道完整摘要，也不能命中当前租户私有视图。
    for (team, image) in [("demo", "missing"), ("second", "private")] {
        assert_eq!(
            crate::placement::cached(&mut tx, "unit", team, image)
                .await
                .unwrap_err()
                .metric
                .as_deref(),
            Some("templateID")
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM admissions")
            .fetch_one(&mut *tx)
            .await?,
        0
    );
    tx.commit().await?;
    let mut jobs = vec![];
    for i in 0..40 {
        let db = if i % 2 == 0 { a.clone() } else { b.clone() };
        let mut u = user.clone();
        if i % 3 == 1 {
            u.team = "second".into()
        }
        jobs.push(tokio::spawn(async move {
            let cfg = Config {
                autoscaling: None,
                browser: false,
                exclusive: String::new(),
                trial: false,
                keep_workspace: false,
                warm: None,
                artifact: None,
                hooks: Default::default(),
                desktop: false,
                shape: Shape::default(),
                template: "base".into(),
                title: "base".into(),
                edition: "flash".into(),
                image: "test".into(),
                timeout: 60,
                max_life: 0,
                renew_after_call: 0,
                idle: 20,
                light_idle: 0,
                retention: 300,
                auto_pause: true,
                auto_wake: true,
                protect_background: true,
                meta: Default::default(),
                env_owner: String::new(),
                env: Default::default(),
                mounts: vec![],
                start: String::new(),
                ready: String::new(),
                source: None,
                network: V::Null,
                build: String::new(),
                pool: None,
            };
            scheduler::allocate(&db, &u, cfg, None, &json!({}), "test").await
        }));
    }
    let mut admitted = 0;
    for task in jobs {
        match task.await? {
            Ok(_) => admitted += 1,
            Err(e) => assert_eq!(e.code, 429, "{e}"),
        }
    }
    assert_eq!(admitted, 2);
    // 仅有分配还没有采样。首次快照只能给出内存和磁盘，CPU 至少要两次计数才能算出。
    let pool = crate::pools::overview(&a).await?.remove(0);
    assert_eq!(pool["missing"], 2);
    assert!(pool["actual"].is_null());
    sqlx::query("INSERT INTO samples SELECT $1,node,team,id,$2 FROM sessions WHERE active")
        .bind(now())
        .bind(json!({"memoryBytes":256, "diskBytes":4096}))
        .execute(&a.db)
        .await?;
    let pool = crate::pools::overview(&a).await?.remove(0);
    assert_eq!(pool["missing"], 2);
    assert!(pool["actual"]["cpuCount"].is_null());
    assert_eq!(pool["actual"]["memoryBytes"].as_f64(), Some(512.));
    let mut permits = vec![];
    for i in 0..8 {
        permits.push(
            quota::Permit::take(if i % 2 == 0 { &a } else { &b }, &user, "", &random(8)).await?,
        );
    }
    assert_eq!(
        quota::Permit::take(&b, &user, "", "extra")
            .await
            .err()
            .unwrap()
            .code,
        429
    );
    let body = json!({"metric":"concurrency","target":12,"reason":"更多并行工具调用"});
    let app = quota::apply(&a, &user, &body, "ask").await?;
    assert_eq!(
        quota::apply(&b, &user, &body, "ask-again")
            .await
            .unwrap_err()
            .code,
        409
    );
    let uid = app["id"].as_str().unwrap();
    let admin = User {
        actor: "operator".into(),
        role: "reviewer".into(),
        ..Default::default()
    };
    let body = json!({"status":"approved","approved":10,"review":"先增加两个并发"});
    let (l, r) = tokio::join!(
        quota::decide(&a, &admin, uid, &body, "r1"),
        quota::decide(&b, &admin, uid, &body, "r2")
    );
    assert!(l.is_ok() ^ r.is_ok());
    assert_eq!(l.err().or(r.err()).unwrap().code, 409);
    permits.push(quota::Permit::take(&a, &user, "", "after").await?);
    let q = quota::summary(&b, &user.account).await?;
    assert_eq!(q["limits"]["concurrency"].as_f64(), Some(10.));
    assert_eq!(q["usage"]["concurrency"], 9);
    assert_eq!(q["usage"]["active"], 2);
    for p in permits {
        p.release().await;
    }
    assert_eq!(
        quota::summary(&a, &user.account).await?["usage"]["concurrency"],
        0
    );
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit WHERE action='quota.approved'")
        .fetch_one(&a.db)
        .await?;
    assert_eq!(n, 1);
    println!(
        "2 pools · 2 teams · 40 creates → 2 accepted · 38 rejected · 2 approvals → 1 committed · 8→10 concurrent · released"
    );
    let owner = User {
        role: "tenant".into(),
        access: "owner".into(),
        ..user.clone()
    };
    quota::set_team(
        &a,
        &owner,
        &owner.account,
        &owner.team,
        &json!({"limits":{"commandConcurrency":1,"concurrency":2}}),
        "cap",
    )
    .await?;
    // 一直持有成功的租约，两个副本的突发请求不能通过先查后写抢到重复名额。
    let mut burst = vec![];
    for i in 0..32 {
        let st = if i % 2 == 0 { a.clone() } else { b.clone() };
        let principal = owner.clone();
        burst.push(tokio::spawn(async move {
            quota::Permit::operation(&st, &principal, "", &random(8), "commandConcurrency").await
        }));
    }
    let mut held = vec![];
    for job in burst {
        match job.await? {
            Ok(permit) => held.push(permit),
            Err(e) => {
                assert_eq!(e.reason, "team_quota");
                assert_eq!(e.metric.as_deref(), Some("commandConcurrency"));
            }
        }
    }
    assert_eq!(held.len(), 1);
    held.push(quota::Permit::operation(&b, &owner, "", "watch", "watchConcurrency").await?);
    let other = User {
        team: "second".into(),
        ..owner.clone()
    };
    held.push(quota::Permit::operation(&a, &other, "", "other", "commandConcurrency").await?);
    assert_eq!(
        quota::summary(&a, &owner.account).await?["usage"]["concurrency"],
        3
    );
    held[0].renew().await?;
    for permit in held {
        permit.release().await;
    }
    let q = quota::summary(&b, &owner.account).await?;
    assert_eq!(q["usage"]["concurrency"], 0);
    for t in q["teams"].as_array().unwrap() {
        for key in ["concurrency", "commandConcurrency", "watchConcurrency"] {
            assert_eq!(t["usage"][key], 0);
        }
    }
    sqlx::query(
        "UPDATE admissions SET ts=extract(epoch FROM clock_timestamp())-61 WHERE account=$1",
    )
    .bind(&owner.account)
    .execute(&a.db)
    .await?;
    let q = quota::summary(&b, &owner.account).await?;
    assert_eq!(q["usage"]["coresPerMinute"], 0);
    assert!(
        q["teams"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["usage"]["coresPerMinute"] == 0)
    );
    println!("PASS 32 并发命令仅 1 个持有租约，其他分项和工作区可用，续约释放与滚动窗口回收");
    billing::verify(&a, &user).await?;
    sqlx::query(&format!("DROP SCHEMA {} CASCADE", a.ns))
        .execute(&a.db)
        .await?;
    Ok(())
}
