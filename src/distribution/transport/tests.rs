use super::*;

#[test]
fn daemon_sharing_requires_a_fresh_grant() {
    let paused = upload_rules(&json!({"uploads": false}), 125_000_000);
    assert!(paused.contains("flush set"));
    assert!(!paused.contains("add element"));
    let ready = upload_rules(&json!({"uploads":true, "uploadPercent":20}), 125_000_000);
    assert!(ready.contains("add element"));
    assert!(ready.contains("24414 kbytes/second"));
}
#[test]
fn nbdkit_sector_and_final_range() {
    let mut h = HeaderMap::new();
    h.insert("range", "bytes=4096-8192".parse().unwrap());
    assert_eq!(source_range(&h, 8192, true), Some((4096, 8191)));
    assert_eq!(source_range(&h, 8192, false), None);
    assert_eq!(source_range(&h, 16384, false), Some((4096, 8192)));
    h.insert("range", "bytes=4096-8191".parse().unwrap());
    assert_eq!(source_range(&h, 8192, true), Some((4096, 8191)));
}
#[test]
fn bounded_ranges() {
    let mut h = HeaderMap::new();
    assert_eq!(range(&h, 4096), None);
    for value in [
        "bytes=-2",
        "bytes=0-2,8-9",
        "bytes=2-1",
        "bytes=0-4096",
        "bytes=+0-8",
        "bytes=0-18446744073709551616",
        "bits=1-2",
    ] {
        h.insert("range", value.parse().unwrap());
        assert_eq!(range(&h, 4096), None);
    }
    h.insert("range", "bytes=0-".parse().unwrap());
    assert_eq!(range(&h, MAX + 1), None);
    assert_eq!(range(&h, MAX), Some((0, MAX - 1)));
    h.append("range", "bytes=0-1".parse().unwrap());
    assert_eq!(range(&h, 4096), None);
}

#[tokio::test]
async fn exact_response_only() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/{kind}",
        get(
            |axum::extract::Path(kind): axum::extract::Path<String>| async move {
                let status = if kind == "ignored" {
                    Status::OK
                } else {
                    Status::PARTIAL_CONTENT
                };
                let content = if kind == "offset" {
                    "bytes 2-3/8"
                } else {
                    "bytes 1-2/8"
                };
                let body = if kind == "short" { "a" } else { "ab" };
                (status, [("content-range", content)], body)
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for kind in ["ignored", "offset", "short", "exact"] {
        let req = client.get(format!("http://{addr}/{kind}"));
        let response = fetch::receive(req, 1, 2, 8).await;
        assert_eq!(response.is_ok(), kind == "exact");
    }
    server.abort()
}

#[test]
fn replacing_file_invalidates_share() {
    let a = tempfile::NamedTempFile::new().unwrap();
    let b = tempfile::NamedTempFile::new().unwrap();
    let verified = fs::metadata(a.path()).unwrap();
    assert!(fetch::unchanged(
        &verified,
        &fs::metadata(a.path()).unwrap()
    ));
    fs::rename(b.path(), a.path()).unwrap();
    assert!(!fetch::unchanged(
        &verified,
        &fs::metadata(a.path()).unwrap()
    ));
}

#[test]
fn seed_grant_only_allows_public_piece_and_probe() {
    let path = "/distribution/v2/public/packs/test.erofs";
    let mut g = Grant {
        until: Instant::now() + Duration::from_secs(5),
        path: path.into(),
        start: PIECE,
        end: 2 * PIECE - 1,
        piece: Arc::default(),
        probe: Flight::new(),
    };
    assert!(g.allows(path, 0, 0));
    assert!(g.allows(path, PIECE, 2 * PIECE - 1));
    assert!(!g.allows(path, 0, PIECE - 1));
    assert!(!g.allows(path, PIECE, 2 * PIECE));
    assert!(!g.allows("/distribution/v2/public/packs/another.erofs", 0, 0));
    g.path = "/distribution/v2/private/packs/test.erofs".into();
    assert!(!g.allows(&g.path, 0, 0));
    g.path = path.into();
    g.until = Instant::now();
    assert!(!g.allows(path, 0, 0));
}
