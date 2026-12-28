#[path = "../src/scheduler/index.rs"]
mod index;
use index::*;
use serde_json::json;
#[test]
fn heartbeat_move_expire_and_rebuild() {
    let mut index = Index::default();
    let mut update = |id: &str, region: &str, pool: &str, image: &str| {
        index.update(
            id.into(),
            region.into(),
            pool.into(),
            vec![image.into()],
            20.,
        )
    };
    update("a", "jp", "one", "linux");
    update("b", "jp", "two", "linux");
    update("c", "us", "one", "linux");
    assert_eq!(
        index
            .candidates("jp", Some("one"), Some("linux"), 15.)
            .unwrap(),
        ["a"]
    );
    index.update(
        "a".into(),
        "us".into(),
        "two".into(),
        vec!["desktop".into()],
        25.,
    );
    assert!(index.candidates("jp", Some("one"), None, 15.).is_none());
    assert!(
        index
            .candidates("us", Some("two"), Some("linux"), 15.)
            .is_none()
    );
    assert_eq!(index.candidates("us", None, None, 21.).unwrap(), ["a"]);
    assert!(index.candidates("us", None, None, 25.).is_none());
    let rebuilt = Index::default();
    assert!(rebuilt.candidates("us", None, None, 0.).is_none());
}
#[test]
fn pressure_reduces_only_local_resource_headroom() {
    let config = json!({"cpu":4.0,"memory":2.0,"disk":3.0});
    let mut health = json!({"placement":{"pressurePercent10s":{"cpu":60.,"memory":0.,"io":0.}}});
    assert_eq!(adaptive_node(&config, &health), config);
    health["placement"]["pressurePercent10s"] = json!({"cpu":75.,"memory":0.,"io":90.});
    assert_eq!(
        adaptive_node(&config, &health),
        json!({"cpu":2.5,"memory":2.0,"disk":1.0})
    );
    health["memoryPressure"] = json!({"stage":"reclaim","usedPercent":75.});
    assert_eq!(
        adaptive_node(&config, &health),
        json!({"cpu":2.5,"memory":1.5,"disk":1.0})
    );
    health["placement"]["pressurePercent10s"] = json!({"cpu":null,"memory":99.,"io":0.});
    assert_eq!(
        adaptive_node(&config, &health),
        json!({"cpu":1.0,"memory":1.0,"disk":3.0})
    );
}

#[test]
fn stale_unknown_or_stressed_nodes_cannot_receive_migrations() {
    let mut health = json!({});
    assert!(accepts_load(&health, false, 100.));
    assert!(!accepts_load(&health, true, 100.));
    health["memoryPressure"] = json!({"stage":"normal","hostId":"h","usedPercent":54.,"availableBytes":1024,"totalBytes":2048,"observedAt":99.});
    assert!(accepts_load(&health, true, 100.));
    assert!(!accepts_load(&health, false, 115.));
    health["memoryPressure"]["migrating"] = json!(true);
    assert!(!accepts_load(&health, false, 100.));
    health["memoryPressure"]["migrating"] = json!(false);
    health["memoryPressure"]["stage"] = json!("reclaim");
    assert!(accepts_load(&health, false, 100.));
    assert!(!accepts_load(&health, true, 100.));
    for stage in ["stop", "migrate", "pause", "emergency", "unknown", ""] {
        health["memoryPressure"]["stage"] = json!(stage);
        assert!(!accepts_load(&health, false, 100.));
        assert!(!accepts_load(&health, true, 100.));
    }
}

#[test]
fn emergency_reserve_and_cgroup_limit_survive_overcommit() {
    let mut health = json!({"memoryAvailable":900});
    assert_eq!(available_memory(&health), 900);
    health["memoryPressure"] = json!({"totalBytes":2000,"availableBytes":500});
    assert_eq!(available_memory(&health), 400);
    health["memoryPressure"]["headroomBytes"] = json!(312);
    assert_eq!(available_memory(&health), 312);
    health["memoryAvailable"] = json!(300);
    assert_eq!(available_memory(&health), 300);
    health["memoryPressure"]["availableBytes"] = json!(99);
    assert_eq!(available_memory(&health), 0);
}
