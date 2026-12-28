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
    ensure!(
        env::var(ENDPOINT)? == "http://127.0.0.1:45293"
            && store::scope().starts_with("opensandbox_test_"),
        "仅限本地验收"
    );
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

#[tokio::test]
#[ignore = "tests/gc-live.sh minio-data provides a fresh bucket and schema"]
async fn minio_data() -> Result<()> {
    use crate::checkpoint::{Checkpoint, prepare_worker, remote};
    use std::fs;
    let ns = store::scope();
    ensure!(
        env::var(ENDPOINT)? == "http://127.0.0.1:45293"
            && ns.starts_with("opensandbox_test_")
            && env::var("OPENSANDBOX_ARTIFACT_BUCKET")? == ns.replace('_', "-")
            && env::var("OPENSANDBOX_GC_EXCLUSIVE")? == format!("{}/{ns}", ns.replace('_', "-")),
        "仅限临时专属桶"
    );
    let mut objects = BTreeMap::new();
    list("", &mut objects).await?;
    ensure!(objects.is_empty(), "需要空桶");
    prepare_worker()?;
    let temp = tempfile::tempdir()?;
    let work = temp.path().join("work");
    fs::create_dir(&work)?;
    let mut data = vec![0; 4 * 1024 * 1024];
    openssl::rand::rand_bytes(&mut data)?;
    let mut sizes = vec![];
    let mut versions = vec![];
    for generation in 1..=2 {
        // 仅修改首字节，归档头可变化，后续完整数据块仍应跨代复用。
        data[0] = generation as u8;
        fs::write(work.join("proof"), &data)?;
        let cp = Checkpoint {
            origin: "probe",
            generation,
            image: "test",
        };
        let path = temp.path().join(generation.to_string());
        cp.save(&path, &work, None)?;
        let prefix = format!("snapshots/probe{generation}");
        let hashes = remote::upload(&prefix, &path, false)?;
        let info = &hashes["blocksV1"]["work.enc"];
        let reused = info["reused"].as_u64().unwrap();
        let blocks = info["blocks"].as_u64().unwrap();
        let mut next = BTreeMap::new();
        list("", &mut next).await?;
        let added = next
            .iter()
            .filter(|(key, _)| !objects.contains_key(*key))
            .collect::<Vec<_>>();
        assert_eq!(added.len() as u64, blocks - reused + 2);
        let bytes = added.iter().map(|(_, item)| item.size).sum::<u64>();
        println!(
            "generation={generation} blocks={blocks} reused={reused} new_object_bytes={bytes}"
        );
        if generation == 1 {
            assert_eq!(reused, 0);
        } else {
            assert!(reused >= 3 && bytes < sizes[0]);
        }
        sizes.push(bytes);
        objects = next;
        versions.push((cp, prefix, hashes));
    }
    let restore = |n: usize| -> Result<()> {
        let (cp, prefix, hashes) = &versions[n];
        let readback = tempfile::tempdir()?;
        let cached = readback.path().join("cache");
        let restored = readback.path().join("restored");
        fs::create_dir(&restored)?;
        remote::fetch(prefix, &cached, hashes)?;
        cp.load(&cached, false, Some(&restored), None)?;
        let result = fs::read(restored.join("proof"))?;
        ensure!(
            result[0] == (n + 1) as u8 && result[1..] == data[1..],
            "恢复内容不符"
        );
        Ok(())
    };
    restore(0)?;
    restore(1)?;
    println!("PASS MinIO two generations reused blocks and restored both snapshots");
    let online = vec!["--online".to_owned()];
    let current = collect(&online, || chrono::Utc::now().timestamp()).await?;
    assert_eq!(current["count"], 0);
    // 在线模式只处理无主快照，跨代共享块不属于在线回收范围。
    let later = || chrono::Utc::now().timestamp() + 90000;
    let plan = collect(&online, later).await?;
    assert_eq!(
        plan["objects"],
        json!(["snapshots/probe1/manifest", "snapshots/probe1/work.enc"])
    );
    let apply = vec![
        online[0].clone(),
        "--apply".to_owned(),
        plan["plan"].as_str().unwrap().to_owned(),
    ];
    let result = collect(&apply, later).await?;
    assert_eq!(result["applied"], true);
    assert_eq!(result["count"], 2);
    let mut remaining = BTreeMap::new();
    list("", &mut remaining).await?;
    objects.retain(|k, _| !k.starts_with("snapshots/probe1/"));
    assert!(objects.keys().eq(remaining.keys()));
    restore(1)?;
    assert_eq!(collect(&online, later).await?["count"], 0);
    println!(
        "PASS MinIO online GC with simulated 25h age removed only orphan snapshot and retained live restore"
    );
    // 双路增量传输：损坏内存分片时，工作盘即使上传成功，也不能产生可读的新清单。
    let cp = Checkpoint {
        origin: "pair",
        generation: 1,
        image: "test",
    };
    let state = temp.path().join("state");
    fs::create_dir(&state)?;
    fs::write(state.join("pages.img"), &data)?;
    let sealed = temp.path().join("sealed");
    cp.save(&sealed, &work, Some(&state))?;
    let key = "snapshots/pair";
    let memory = sealed.join("memory.enc");
    let hidden = temp.path().join("hidden");
    fs::rename(&memory, &hidden)?;
    assert!(remote::upload(key, &sealed, true).is_err());
    assert!(exists("snapshots/pair/work.enc")?);
    assert!(!exists("snapshots/pair/manifest")?);
    fs::rename(&hidden, &memory)?;
    let hashes = remote::upload(key, &sealed, true)?;
    let cached = temp.path().join("cache");
    fs::create_dir(&cached)?;
    fs::write(cached.join("old"), b"keep")?;
    let mut bad = hashes.clone();
    bad["blocksV1"]["work.enc"]["sha"] = json!("0".repeat(64));
    assert!(remote::fetch(key, &cached, &bad).is_err());
    assert_eq!(fs::read(cached.join("old"))?, b"keep");
    remote::fetch(key, &cached, &hashes)?;
    let files = temp.path().join("files");
    let pages = temp.path().join("pages");
    fs::create_dir(&files)?;
    fs::create_dir(&pages)?;
    cp.load(&cached, true, Some(&files), Some(&pages))?;
    assert!(fs::read(files.join("proof"))? == data);
    assert!(fs::read(pages.join("pages.img"))? == data);
    println!("PASS MinIO paired checkpoint failure, cache retention and retry");
    // 同批恢复只解封一份内存，两个工作盘可分别改写。删除源缓存不会打断已持有的分支。
    let batch = remote::RestoreBatch::pin(&cached, temp.path(), true).unwrap();
    fs::remove_dir_all(&cached)?;
    let left = tempfile::tempdir()?;
    let right = tempfile::tempdir()?;
    let (a, b) = std::thread::scope(|scope| {
        let branch = scope.spawn(|| batch.load(&cp, left.path()));
        let b = batch.load(&cp, right.path());
        (branch.join().unwrap(), b)
    });
    let state = a?.to_owned();
    assert_eq!(state, b?);
    assert!(fs::read(state.join("pages.img"))? == data);
    fs::write(left.path().join("proof"), b"left")?;
    assert!(fs::read(right.path().join("proof"))? == data);
    let other = Checkpoint {
        generation: 2,
        ..cp
    };
    assert!(batch.load(&other, tempfile::tempdir()?.path()).is_err());
    drop(batch);
    assert!(!state.exists());
    println!(
        "PASS parallel branches shared the restore input, isolated writes and removed plaintext"
    );
    Ok(())
}
