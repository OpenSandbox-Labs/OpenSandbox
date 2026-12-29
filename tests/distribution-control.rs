//! 与宿主采样分离，固定输入验证压力下的停传语义。
#![allow(dead_code)]
#[path = "../src/distribution/policy.rs"]
mod policy;
use policy::Policy;
use serde_json::json;
#[test]
fn defaults_and_limits() {
    let p = json!(Policy::default());
    assert_eq!(p["uploadPercent"], 20);
    assert_eq!(p["backgroundPercent"], 30);
    assert_eq!(p["maxSources"], 4);
    assert_eq!(p["maxUploads"], 8);
    assert_eq!(p["crossZone"], false);
    assert_eq!(p["originFallback"], true);
    for (field, value) in [
        ("cpuPercent", 0),
        ("diskPercent", 101),
        ("maxSources", 17),
        ("maxUploads", 65),
    ] {
        let mut data = p.clone();
        data[field] = json!(value);
        assert!(!serde_json::from_value::<Policy>(data).unwrap().valid());
    }
    let _ = policy::sample();
    let _ = policy::sample();
}
#[test]
fn worker_pressure() {
    let p: Policy =
        serde_json::from_value(json!({"p2p":true,"uploads":true,"seeds":["node"]})).unwrap();
    let health = json!({"memoryPressure":{"stage":"normal","observedAt":model::now()},"storageTotal":100,"storageFree":60});
    let ready = p.effective("node", "a", "ready", false, &health, Default::default());
    assert_eq!(ready["seed"], true);
    assert_eq!(ready["uploads"], true);
    assert_eq!(ready["paused"], false);
    for reason in [
        "memory",
        "manual",
        "migration",
        "drain",
        "disk",
        "cpu",
        "network",
        "io",
    ] {
        let mut h = health.clone();
        let mut usage = policy::Usage::default();
        match reason {
            "memory" => h["memoryPressure"]["stage"] = json!("emergency"),
            "migration" => h["memoryPressure"]["migrating"] = json!(true),
            "disk" => h["storageFree"] = json!(20),
            "cpu" => usage.cpu = 80.,
            "network" => usage.network = 75.,
            "io" => usage.disk = 95.,
            _ => {}
        }
        let v = p.effective(
            "node",
            "a",
            if reason == "drain" { "drain" } else { "ready" },
            reason == "manual",
            &h,
            usage,
        );
        assert_eq!(v["reasons"], json!([reason]));
        assert_eq!(v["paused"], true);
        assert_eq!(v["uploads"], false);
    }
}

#[allow(dead_code)]
#[path = "../src/scheduler/index.rs"]
mod index;

#[test]
fn seed_obeys_pressure_and_overcommit() {
    let configured = json!({"cpu":4,"memory":2,"disk":3});
    let policy: Policy = serde_json::from_value(json!({
        "p2p":true,"uploads":true,"seeds":["node"],"maxUploads":1,"maxSources":2,
        "uploadPercent":5,"backgroundPercent":10,"networkPercent":60
    }))
    .unwrap();
    let now = model::now();
    let mut h = json!({
        "storageFree":90,"storageTotal":100,"memoryAvailable":700,
        "placement":{"pressurePercent10s":{"cpu":0,"memory":0,"io":0}},
        "memoryPressure":{"stage":"normal","usedPercent":55,"observedAt":now,
            "availableBytes":450,"totalBytes":1000,"hostId":"h"}
    });
    let at = |h: &serde_json::Value, network| {
        policy.effective(
            "node",
            "z",
            "ready",
            false,
            h,
            policy::Usage {
                network,
                ..Default::default()
            },
        )
    };
    assert!(index::accepts_load(&h, true, now));
    assert_eq!(
        index::adaptive_node(&configured, &h),
        json!({"cpu":4.0,"memory":2.0,"disk":3.0})
    );
    assert_eq!(index::available_memory(&h), 400);
    let ready = at(&h, 59.99);
    assert_eq!(ready["uploads"], true);
    assert_eq!(ready["maxUploads"], 1);
    assert_eq!(ready["maxSources"], 2);
    assert_eq!(ready["uploadPercent"], 5);
    assert_eq!(ready["backgroundPercent"], 10);
    // 同时触发链路阈值和内存回收。种子身份不豁免限流，已有超卖额度按 PSI 收紧。
    h["memoryPressure"]["stage"] = json!("reclaim");
    h["memoryPressure"]["usedPercent"] = json!(75);
    h["placement"]["pressurePercent10s"]["cpu"] = json!(91);
    let reclaim = at(&h, 60.);
    assert_eq!(reclaim["seed"], true);
    assert_eq!(reclaim["uploads"], false);
    assert_eq!(reclaim["reasons"], json!(["memory", "network"]));
    assert_eq!(
        index::adaptive_node(&configured, &h),
        json!({"cpu":1.0,"memory":1.5,"disk":3.0})
    );
    assert!(!index::accepts_load(&h, true, now));
    assert!(index::accepts_load(&h, false, now));
    h["memoryPressure"]["stage"] = json!("migrate");
    h["memoryPressure"]["migrating"] = json!(true);
    assert!(!index::accepts_load(&h, false, now));
    assert_eq!(index::adaptive_node(&configured, &h)["memory"], 1.0);
    assert_eq!(at(&h, 0.)["uploads"], false);
    h["memoryPressure"]["stage"] = json!("normal");
    h["memoryPressure"]["migrating"] = json!(false);
    h["memoryPressure"]["observedAt"] = json!(now - 16.);
    assert!(!index::accepts_load(&h, false, now));
    assert_eq!(at(&h, 0.)["uploads"], false);
    h["memoryPressure"]["observedAt"] = json!(now);
    assert!(index::accepts_load(&h, false, now));
    assert_eq!(at(&h, 0.)["uploads"], true);
}

#[test]
fn seed_cannot_enable_uploads_on_its_own() {
    let h = json!({"storageTotal":100,"storageFree":99,"memoryPressure":{"stage":"normal","observedAt":model::now()}});
    for (p2p, uploads) in [(false, false), (false, true), (true, false), (true, true)] {
        let p: Policy =
            serde_json::from_value(json!({"p2p":p2p,"uploads":uploads,"seeds":["node"]})).unwrap();
        let effective = p.effective("node", "z", "ready", false, &h, Default::default());
        assert_eq!(effective["uploads"], p2p && uploads);
        assert_eq!(effective["seed"], true);
    }
}

include!("distribution-control/rbac.rs");
