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
fn pressure_reduces_only_headroom() {
    let ratios = json!({"cpu":4.0,"memory":2.0,"disk":1.0});
    assert_eq!(adaptive(&ratios, 0.), ratios);
    assert_eq!(
        adaptive(&ratios, 75.),
        json!({"cpu":2.5,"memory":1.5,"disk":1.0})
    );
    assert_eq!(
        adaptive(&ratios, 100.),
        json!({"cpu":1.0,"memory":1.0,"disk":1.0})
    );
}
