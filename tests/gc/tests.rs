use super::*;
#[test]
fn gc_protects_shared_blocks_and_fails_closed() {
    let mut index = vec![0; 16];
    index.extend_from_slice(&[7; 32]);
    let mut live = BTreeSet::new();
    mark(&index, 1, &mut live).unwrap();
    mark(&index, 1, &mut live).unwrap();
    assert_eq!(live.len(), 1);
    assert!(mark(&index, 2, &mut live).is_err());
    assert!(plan(&BTreeMap::new(), &live, 100).is_err());
    let mut items = BTreeMap::new();
    let shared = format!("blocks/v1/{}", hex::encode([7; 32]));
    let orphan = format!("blocks/v1/{}", hex::encode([8; 32]));
    for key in [
        &shared[..],
        &orphan,
        "snapshots/old/manifest",
        "checkpoints/id/2/work.enc",
        "snapshots/old/other",
        "blocks/v1/bad",
        "snapshots/../manifest",
    ] {
        items.insert(
            key.to_owned(),
            Item {
                key: key.into(),
                size: 4,
                last_modified: "1970-01-01T00:00:01Z".into(),
                etag: "etag".into(),
            },
        );
    }
    live.insert("checkpoints/id/2/work.enc".into());
    assert!(plan(&items, &live, 1).unwrap().is_empty());
    let candidates = plan(&items, &live, 100).unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.contains_key(&orphan) && candidates.contains_key("snapshots/old/manifest"));
}
