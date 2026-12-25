use super::policy;
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

struct Origin {
    root: PathBuf,
    inject: AtomicBool,
    challenged: AtomicBool,
    rules: Value,
    auth: String,
}

async fn serve(
    State(origin): State<Arc<Origin>>,
    method: Method,
    uri: Uri,
    mut headers: HeaderMap,
    body: Bytes,
) -> Response {
    // 只模拟可信代理解密后的请求，回环监听不修改生产 DNS、证书或目标地址校验。
    assert!(!headers.contains_key("authorization"));
    let empty = json!({});
    let net = if origin.inject.load(Ordering::SeqCst) {
        &origin.rules
    } else {
        &empty
    };
    let path = uri.path_and_query().unwrap().as_str();
    if policy::transform(net, "git.test", 443, Some((&method, path)), &mut headers).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    if headers.get("authorization").map(|v| v.as_bytes()) != Some(origin.auth.as_bytes()) {
        origin.challenged.store(true, Ordering::SeqCst);
        return (
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Basic realm=git")],
        )
            .into_response();
    }
    let mut child = Command::new("git")
        .arg("http-backend")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_PROJECT_ROOT", &origin.root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", method.as_str())
        .env("PATH_INFO", uri.path())
        .env("QUERY_STRING", uri.query().unwrap_or_default())
        .env("CONTENT_LENGTH", body.len().to_string())
        .env(
            "CONTENT_TYPE",
            headers
                .get("content-type")
                .map_or("", |v| v.to_str().unwrap()),
        )
        .env(
            "HTTP_GIT_PROTOCOL",
            headers
                .get("git-protocol")
                .map_or("", |v| v.to_str().unwrap()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&body).await.unwrap();
    let output = timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    // 只转发 CGI 的媒体类型，pack 部分始终按二进制处理。
    let bytes = output.stdout;
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let mime = std::str::from_utf8(&bytes[..end])
        .unwrap()
        .lines()
        .find_map(|s| s.strip_prefix("Content-Type: "))
        .unwrap();
    ([("content-type", mime)], bytes[end + 4..].to_vec()).into_response()
}

async fn git(root: &Path, args: &[&str]) -> Output {
    timeout(
        Duration::from_secs(15),
        Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(root)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn private_git_http_backend_clone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(git(root, &["init", "repo.git"]).await.status.success());
    std::fs::write(root.join("repo.git/proof"), "private content").unwrap();
    assert!(
        git(root, &["-C", "repo.git", "add", "proof"])
            .await
            .status
            .success()
    );
    assert!(
        git(
            root,
            &[
                "-C",
                "repo.git",
                "-c",
                "user.email=test@git.test",
                "-c",
                "user.name=test",
                "commit",
                "-m",
                "seed"
            ]
        )
        .await
        .status
        .success()
    );

    let token = crate::model::id("test");
    let encoded = STANDARD.encode(format!("test:{token}"));
    let auth = format!("Basic {encoded}");
    let rules = json!({"rules":{"git.test:443":[{"transform":{"headers":{
        "fc.sandbox.network.git-repository":"/repo.git", "Authorization":auth
    }}}]}});
    policy::validate(&rules).unwrap();
    let origin = Arc::new(Origin {
        root: root.into(),
        inject: AtomicBool::new(false),
        challenged: AtomicBool::new(false),
        rules,
        auth,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/repo.git", listener.local_addr().unwrap());
    let app = Router::new().fallback(serve).with_state(origin.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let anonymous = git(root, &["clone", &url, "anonymous"]).await;
    assert!(!anonymous.status.success());
    assert!(origin.challenged.load(Ordering::SeqCst));
    origin.inject.store(true, Ordering::SeqCst);
    let result = git(
        root,
        &[
            "-c",
            "protocol.version=2",
            "clone",
            "--depth",
            "1",
            &url,
            "checkout",
        ],
    )
    .await;
    server.abort();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("checkout/proof")).unwrap(),
        "private content"
    );
    let config = std::fs::read_to_string(root.join("checkout/.git/config")).unwrap();
    assert!(config.contains(&url) && !config.contains(&encoded) && !config.contains(&token));
}
