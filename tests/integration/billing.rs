//! 独立 PG 测试空间中的确定性跨日样本，不依赖测试机恰好在零点运行。
use crate::{billing, gateway::Call, model::*, store::Store};
use serde_json::json;
use std::net::Ipv4Addr;

pub(super) async fn verify(st: &Store, user: &User) -> anyhow::Result<()> {
    let mut tx = st.db.begin().await?;
    Store::add(
        &mut tx,
        user,
        "volume",
        "vol-rollback",
        "rollback",
        json!({"sizeMB":64,"status":"ready"}),
    )
    .await?;
    let count = "SELECT count(*) FROM retained_usage WHERE resource='vol-rollback'";
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&mut *tx)
            .await?,
        1
    );
    tx.rollback().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&st.db)
            .await?,
        0
    );

    // 升级时若卷正在扩容，sizeMB 是准入预留值。重放迁移也只能计一次原容量。
    let mut migration = st.db.begin().await?;
    sqlx::query("DELETE FROM settings WHERE name='storageMeterSince'")
        .execute(&mut *migration)
        .await?;
    Store::add(
        &mut migration,
        user,
        "volume",
        "vol-old",
        "old",
        json!({
            "sizeMB":64,"priorMB":32,"targetMB":64,"status":"resizing"
        }),
    )
    .await?;
    for _ in 0..2 {
        sqlx::raw_sql(include_str!("../../src/billing.sql"))
            .execute(&mut *migration)
            .await?;
    }
    let bytes: Vec<i64> =
        sqlx::query_scalar("SELECT bytes FROM retained_usage WHERE resource='vol-old'")
            .fetch_all(&mut *migration)
            .await?;
    assert_eq!(bytes, vec![32 * MIB as i64]);
    migration.rollback().await?;

    let midnight = 1_735_660_800_i64;
    sqlx::query(
        "INSERT INTO usage_intervals
            VALUES('demo','sample-1',$1::float8-60,$1::float8+60,1.5,512,64),
            ('second','sample-2',$1::float8-60,$1::float8+60,3,1024,64)",
    )
    .bind(midnight as f64)
    .execute(&st.db)
    .await?;
    sqlx::query(
        "INSERT INTO retained_usage(team,kind,resource,since,until,bytes)
            VALUES('demo','volume','vol-1',$1::float8-10,$1::float8+5,2147483648)",
    )
    .bind(midnight as f64)
    .execute(&st.db)
    .await?;
    let c = Call {
        share: None,
        st: st.clone(),
        user: user.clone(),
        method: "GET".into(),
        path: "/console/billing".into(),
        raw: Default::default(),
        headers: Default::default(),
        rid: "report".into(),
        arrived: now(),
        ip: Ipv4Addr::LOCALHOST.into(),
        sid: String::new(),
        file_link: None,
        api_host: None,
        query: [
            ("start".into(), (midnight - 5).to_string()),
            ("end".into(), (midnight + 15).to_string()),
        ]
        .into(),
    };
    let d = billing::report(&c).await?;
    assert_eq!(d["details"].as_array().unwrap().len(), 4);
    assert_eq!(d["details"][0]["kind"], "legacy");
    assert_eq!(d["daily"]["2024-12-31"]["seconds"].as_f64(), Some(5.));
    assert_eq!(d["daily"]["2025-01-01"]["seconds"].as_f64(), Some(15.));
    assert_eq!(d["usage"]["cpuSeconds"].as_f64(), Some(30.));
    assert_eq!(d["usage"]["memoryGiBSeconds"].as_f64(), Some(10.));
    assert_eq!(d["usage"]["diskGiBSeconds"].as_f64(), Some(1.25));
    assert_eq!(d["usage"]["volumeGiBSeconds"].as_f64(), Some(20.));
    assert_eq!(d["workspaces"]["demo"], d["usage"]);
    Ok(())
}

// 运行段起点先写 JSONB 会话，暂停段终点直接写 PG float8。二者必须逐位一致，不能容忍一程舍入。
#[test]
fn metering_boundary_roundtrips() {
    let ts = 1_797_330_840.337_041_9_f64;
    for tick in ts.to_bits() - 512..=ts.to_bits() + 512 {
        let original = f64::from_bits(tick);
        let raw = serde_json::to_vec(&serde_json::json!({"metered":original})).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(value["metered"].as_f64().unwrap().to_bits(), tick);
    }
}
