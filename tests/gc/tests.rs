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

#[tokio::test]
#[ignore = "tests/gc-live.sh supplies a temporary MinIO container"]
async fn gc_live_object() -> Result<()> {
    ensure!(env::var(ENDPOINT)? == "http://127.0.0.1:45293" && store::scope().starts_with("opensandbox_test_"), "仅限本地验收");
    let data = tempfile::NamedTempFile::new()?;
    let key = format!("blocks/v1/{}", digest(rand::random::<[u8; 32]>()));
    std::fs::write(data.path(), b"first")?;
    put_async(&key, data.path()).await?;
    let mut items = BTreeMap::new();
    list("blocks/v1/", &mut items).await?;
    let etag = &items[&key].etag;
    // 模拟盘点后替换对象，旧计划不能删除新内容。
    std::fs::write(data.path(), b"second")?;
    put_async(&key, data.path()).await?;
    assert!(delete_if_match(&key, etag).await.is_err());
    assert!(exists_async(&key).await?);
    items.clear();
    list("blocks/v1/", &mut items).await?;
    delete_if_match(&key, &items[&key].etag).await?;
    assert!(!exists_async(&key).await?);
    Ok(())
}
