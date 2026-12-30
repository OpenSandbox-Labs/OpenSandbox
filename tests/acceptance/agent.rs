//! 模拟 Agent 断线、并行探索及安全预览。证书和临时私钥只用于这个隔离命名空间。
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use tokio::time::sleep;

async fn until_state(api: &Api, sid: &str, state: &str) -> anyhow::Result<()> {
    for _ in 0..40 {
        let (code, detail) = api
            .send(Method::GET, &format!("/sandboxes/{sid}"), V::Null)
            .await?;
        if code == 200 && detail["state"] == state {
            return Ok(());
        }
        ensure!(code == 200 || code == 409, "等待状态时 HTTP {code}");
        sleep(Duration::from_millis(250)).await;
    }
    anyhow::bail!("等待 {state} 超时")
}

pub(super) async fn sessions(first: &Api, other: &Api) -> anyhow::Result<()> {
    let sid = first
        .instance(json!({"metadata":{"job":"compare"},"idleSeconds":39}))
        .await?;
    let path = format!("/sandboxes/{sid}");
    ensure!(
        first
            .cell(&sid, "f=open('plan','w'); f.write('A'); f.close(); x=5; x")
            .await?
            == "5"
    );
    let snap_count = first
        .get("/console/snapshots")
        .await?
        .as_array()
        .unwrap()
        .len();
    // 账号可同时运行三个，父实例占一个。只对成功的两项收集结果，不能盲目重放整批调用。
    let branch_key = random(16);
    let submit = |port: u16, n: u8| {
        first
            .client
            .post(format!("{}{path}/fork", url(port)))
            .header(&first.key, &first.value)
            .header("Idempotency-Key", &branch_key)
            .json(&json!({"count":n,"timeout":120}))
            .send()
    };
    let fork: V = submit(api_port(), 3)
        .await?
        .error_for_status()?
        .json()
        .await?;
    let sibling = port("OPENSANDBOX_SECOND_PORT", 19789);
    let again: V = submit(sibling, 3).await?.error_for_status()?.json().await?;
    for i in 0..3 {
        ensure!(fork[i]["sandbox"]["sandboxID"] == again[i]["sandbox"]["sandboxID"]);
        ensure!(fork[i]["error"] == again[i]["error"]);
    }
    ensure!(submit(sibling, 2).await?.status() == 409);
    let st = Store::connect(false).await?;
    let stored: V = sqlx::query_scalar("SELECT outcomes FROM forks WHERE operation=$1")
        .bind(crate::model::digest(&branch_key))
        .fetch_one(&st.db)
        .await?;
    ensure!(!stored.to_string().contains("AccessToken"));
    let parts = fork.as_array().context("缺少分支列表")?;
    ensure!(
        parts.len() == 3 && parts[2]["error"]["code"] == 429,
        "未按分支返回配额错误"
    );
    // 在专用 schema 给三条真实会话布置相同排序时间，检验边界的次排序键。
    ensure!(st.ns.starts_with("opensandbox_test_"));
    let mut expected = vec![
        sid.clone(),
        text(&parts[0]["sandbox"], "sandboxID")?,
        text(&parts[1]["sandbox"], "sandboxID")?,
    ];
    expected.sort_unstable();
    let touched = sqlx::query("UPDATE sessions SET created=1700000000.123456 WHERE id=ANY($1)")
        .bind(&expected)
        .execute(&st.db)
        .await?;
    ensure!(touched.rows_affected() == 3);
    let mut next = String::new();
    for (n, expected_id) in expected.iter().enumerate() {
        let response = first
            .client
            .get(format!(
                "{}/v2/sandboxes?limit=1&metadata=job%3Dcompare&nextToken={next}",
                url(if n % 2 == 0 { api_port() } else { sibling })
            ))
            .header(&first.key, &first.value)
            .send()
            .await?
            .error_for_status()?;
        next = response
            .headers()
            .get("x-next-token")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let rows: V = response.json().await?;
        ensure!(
            rows[0]["sandboxID"] == *expected_id && next.is_empty() == (n == 2),
            "同时间戳跨页排序不稳定"
        );
    }
    println!("PASS 双副本按相同创建时间和实例 ID 顺序遍历三页，无重复和遗漏");
    for (idx, part) in parts[..2].iter().enumerate() {
        let row = &part["sandbox"];
        let child = text(row, "sandboxID")?;
        ensure!(row["metadata"]["job"] == "compare" && row["idleSeconds"] == 39);
        let name = if idx == 0 { "B" } else { "C" };
        let result=first.cell(&child,&format!("x+=1; f=open('plan','a'); f.write('{name}'); f.close(); print(x); open('plan').read()")).await?;
        ensure!(result == format!("'A{name}'"));
        ensure!(first.cell(&child, "x").await? == "6");
        other
            .expect(
                Method::GET,
                &format!("/sandboxes/{child}/metrics"),
                V::Null,
                404,
            )
            .await?;
        first.delete(&format!("/sandboxes/{child}")).await?;
    }
    ensure!(first.cell(&sid, "x").await? == "5");
    ensure!(first.cell(&sid, "open('plan').read()").await? == "'A'");
    ensure!(
        first
            .get("/console/snapshots")
            .await?
            .as_array()
            .unwrap()
            .len()
            == snap_count
    );
    // 只修改独立验收库内的截止时间，等待真正的 Worker 定时回收，不手工删除制品。
    let snap = first
        .post(
            &format!("{path}/snapshots"),
            json!({"memory":false,"retentionSeconds":60,"name":"expires:v1"}),
        )
        .await?;
    let uid = text(&snap, "id")?;
    let archive = crate::engine::Engine::new()?.named(&uid);
    ensure!(archive.join("work.enc").is_file() && !archive.join("memory.enc").exists());
    st.update(
        "demo",
        "snapshot",
        &uid,
        json!({"expiresAt":crate::model::now()-1.}),
    )
    .await?;
    let (code, _) = first
        .send(Method::POST, "/sandboxes", json!({"templateID":uid}))
        .await?;
    ensure!(matches!(code.as_u16(), 400 | 409), "已到期快照仍可使用");
    for _ in 0..80 {
        if !archive.exists() && st.item("demo", "snapshot", &uid).await.is_err() {
            break;
        }
        sleep(Duration::from_millis(150)).await;
    }
    ensure!(
        !archive.exists()
            && first
                .get("/console/snapshots")
                .await?
                .as_array()
                .unwrap()
                .len()
                == snap_count
    );
    let reclaimed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM audit
        WHERE team='demo' AND action='snapshot.reclaimed' AND target=$1)",
    )
    .bind(&uid)
    .fetch_one(&st.db)
    .await?;
    ensure!(reclaimed);
    println!("PASS 只盘快照过期拒绝创建，独立制品与元数据由执行节点回收");
    first.delete(&path).await?;
    println!(
        "PASS HTTP 跨 API 分叉重试与冲突、部分成功、继承策略、内存和工作盘各自独立、临时快照回收"
    );

    let sid = first
        .instance(json!({"templateID":"web","idleSeconds":2,"timeout":120}))
        .await?;
    let path = format!("/sandboxes/{sid}");
    let tool = format!("/console{path}/tool");
    let cmd=first.post(&tool,json!({"type":"background","code":"printf ready; printf check >&2; sleep 6; printf complete; printf done >&2"})).await?;
    let pid = cmd["pid"].as_u64().context("未返回后台进程 ID")?;
    let logs = format!("{path}/commands/{pid}/logs");
    sleep(Duration::from_millis(3500)).await;
    let before = first.get(&logs).await?;
    ensure!(before["running"] == true && before["nextStdout"] == 5 && before["nextStderr"] == 5);
    ensure!(first.get(&logs).await? == before);
    other.expect(Method::GET, &logs, V::Null, 404).await?;
    until_state(first, &sid, "paused").await?;
    first.expect(Method::GET, &logs, V::Null, 409).await?;
    first
        .expect(
            Method::POST,
            &tool,
            json!({"type":"preview","port":8888}),
            403,
        )
        .await?;
    ensure!(first.get(&path).await?["state"] == "paused");
    first.post(&format!("{path}/connect"), json!({})).await?;
    let after = first
        .get(&format!("{logs}?stdoutOffset=5&stderrOffset=5"))
        .await?;
    ensure!(
        after["exitCode"] == 0
            && after["stdout"] == B64.encode("complete")
            && after["stderr"] == B64.encode("done")
    );
    first
        .expect(
            Method::GET,
            &format!("{logs}?stdoutOffset=-2"),
            V::Null,
            400,
        )
        .await?;
    first
        .expect(
            Method::GET,
            &format!("{path}/commands/999999/logs"),
            V::Null,
            404,
        )
        .await?;
    first
        .post(&tool, json!({"type":"background","code":"sleep 45"}))
        .await?;
    first.post(&format!("{path}/pause"), json!({})).await?;
    ensure!(first.get(&path).await?["state"] == "paused");
    first.delete(&path).await?;
    println!(
        "PASS 后台繁忙时延迟空闲回收、完成后缩零、拒绝未授权唤醒、双游标断线续读、人工暂停优先"
    );
    // 只通过 REST 续读，不依赖 SDK 全局 poll 游标。64 条历史不能堵死下一个进程。
    let sid = first.instance(json!({"idleSeconds":120})).await?;
    let path = format!("/sandboxes/{sid}");
    let tool = format!("/console{path}/tool");
    let keep = first
        .post(&tool, json!({"type":"background","code":"sleep 90"}))
        .await?;
    for i in 0..65 {
        let r = first
            .post(
                &tool,
                json!({"type":"background","code":format!("printf {i}")}),
            )
            .await?;
        let read = format!("{path}/commands/{}/logs", r["pid"]);
        for n in 0..20 {
            let v = first.get(&read).await?;
            if v["running"] == false {
                ensure!(v["exitCode"] == 0 && v["stdout"] == B64.encode(i.to_string()));
                break;
            }
            ensure!(n < 19);
            sleep(Duration::from_millis(30)).await;
        }
    }
    let ps = first.get(&format!("{path}/commands")).await?;
    let rows = ps["processes"].as_array().unwrap();
    ensure!(
        rows.len() == 64
            && rows
                .iter()
                .any(|p| p["pid"] == keep["pid"] && p["running"] == true)
    );
    first.delete(&path).await?;
    println!("PASS 连续 65 条命令仅通过 REST 读取，历史淘汰保留运行任务");

    let sid = first
        .instance(json!({"idleSeconds":2,"timeout":120}))
        .await?;
    let path = format!("/sandboxes/{sid}");
    let tool = format!("/console{path}/tool");
    let p = first.post(&tool, json!({"type":"terminal"})).await?;
    first.post(&tool,json!({"type":"input","pid":p["pid"],"data":B64.encode("sleep 6; echo finished-$((40+2))\n")})).await?;
    sleep(Duration::from_millis(3750)).await;
    ensure!(
        first.get(&path).await?["state"] == "running",
        "PTY 前台作业执行期间出现空闲暂停"
    );
    until_state(first, &sid, "paused").await?;
    first.post(&format!("{path}/connect"), json!({})).await?;
    let logs = first
        .get(&format!("{path}/commands/{}/logs", p["pid"]))
        .await?;
    ensure!(
        logs["running"] == true
            && String::from_utf8_lossy(&B64.decode(text(&logs, "stdout")?)?)
                .contains("finished-42")
    );
    first.delete(&path).await?;
    println!("PASS 交互终端前台作业保活、回到提示符缩零、唤醒后读取原输出");
    Ok(())
}

fn certificate() -> anyhow::Result<(String, String, reqwest::Certificate)> {
    use openssl::{
        asn1::Asn1Time,
        bn::BigNum,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
        x509::{
            X509, X509NameBuilder,
            extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
        },
    };
    let cert_key = PKey::from_rsa(Rsa::generate(2048)?)?;
    let ca_key = PKey::from_rsa(Rsa::generate(2048)?)?;
    let name = |s: &str| -> anyhow::Result<_> {
        let mut n = X509NameBuilder::new()?;
        n.append_entry_by_text("CN", s)?;
        Ok(n.build())
    };
    let root = name("opensandbox-e2e")?;
    let mut ca = X509::builder()?;
    let mut leaf = X509::builder()?;
    for (i, c) in [&mut ca, &mut leaf].into_iter().enumerate() {
        c.set_version(2)?;
        c.set_serial_number(BigNum::from_u32(i as u32 + 1)?.to_asn1_integer()?.as_ref())?;
        c.set_not_before(Asn1Time::days_from_now(0)?.as_ref())?;
        c.set_not_after(Asn1Time::days_from_now(1)?.as_ref())?;
        c.set_issuer_name(&root)?;
    }
    ca.set_subject_name(&root)?;
    ca.set_pubkey(&ca_key)?;
    ca.append_extension(BasicConstraints::new().critical().ca().build()?)?;
    ca.append_extension(
        KeyUsage::new()
            .critical()
            .key_cert_sign()
            .crl_sign()
            .build()?,
    )?;
    ca.sign(&ca_key, MessageDigest::sha256())?;
    let ca = ca.build();
    leaf.set_subject_name(name("api.opensandbox.test")?.as_ref())?;
    leaf.set_pubkey(&cert_key)?;
    leaf.append_extension(BasicConstraints::new().critical().build()?)?;
    leaf.append_extension(
        SubjectAlternativeName::new()
            .dns("api.opensandbox.test")
            .dns("*.app.opensandbox.test")
            .build(&leaf.x509v3_context(Some(&ca), None))?,
    )?;
    leaf.sign(&ca_key, MessageDigest::sha256())?;
    Ok((
        String::from_utf8(leaf.build().to_pem()?)?,
        String::from_utf8(cert_key.private_key_to_pem_pkcs8()?)?,
        reqwest::Certificate::from_der(&ca.to_der()?)?,
    ))
}

pub(super) async fn tls(first: &Api, other: &Api, sid: &str) -> anyhow::Result<()> {
    let (crt, pk, ca) = certificate()?;
    let body = |name: &str| json!({"name":name,"tls":"1.3","certificate":crt,"privateKey":pk});
    first
        .expect(
            Method::POST,
            "/console/domains",
            body("other.opensandbox.test"),
            400,
        )
        .await?;
    let ctrl = first
        .post("/console/domains", body("api.opensandbox.test"))
        .await?;
    let apps = first
        .post("/console/domains", body("*.app.opensandbox.test"))
        .await?;
    ensure!(ctrl["status"] == "ready" && !apps.to_string().contains("PRIVATE KEY"));
    let tls = port("OPENSANDBOX_TLS_PORT", 19443);
    let addr = format!("127.0.0.1:{tls}").parse()?;
    let host = format!("8000-{sid}.app.opensandbox.test");
    let file_host = format!("49983-{sid}.app.opensandbox.test");
    let server = format!("https://{host}:{tls}/");
    let api = format!("https://api.opensandbox.test:{tls}/sandboxes");
    // 明确本地解析和临时根证书，绝不关闭 TLS 校验，也不依赖机器全局 DNS。
    let client = || {
        Client::builder()
            .no_proxy()
            .add_root_certificate(ca.clone())
            .https_only(true)
            .timeout(Duration::from_secs(6))
            .resolve(&host, addr)
            .resolve(&file_host, addr)
            .resolve("api.opensandbox.test", addr)
    };
    let https = client().build()?;
    let get = |api: &Api| https.get(&server).header(&api.key, &api.value);
    let info = first.get(&format!("/sandboxes/{sid}")).await?;
    ensure!(info.get("envdAccessToken").is_none() && info.get("trafficAccessToken").is_none());
    let access = first
        .post(&format!("/sandboxes/{sid}/connect"), json!({}))
        .await?;
    ensure!(access["domain"] == format!("app.opensandbox.test:{tls}"));
    let token = text(&access, "trafficAccessToken")?;
    ensure!(
        first
            .client
            .post(format!("{}/execute", first.base))
            .header("e2b-sandbox-id", sid)
            .header("e2b-traffic-access-token", &token)
            .json(&json!({"code":"17"}))
            .send()
            .await?
            .status()
            == 404
    );
    let preview = || {
        https
            .get(&server)
            .header("e2b-traffic-access-token", &token)
    };
    for i in 0..25 {
        if let Ok(r) = preview().send().await {
            ensure!(
                r.status() == 200 && r.text().await?.contains("OpenSandbox"),
                "授权预览未返回页面"
            );
            break;
        }
        ensure!(i < 24, "TLS 域名未就绪");
        sleep(Duration::from_millis(200)).await;
    }
    ensure!(
        https
            .get(&api)
            .header(&first.key, &first.value)
            .send()
            .await?
            .status()
            == 200
    );
    ensure!(
        https
            .get(&api)
            .header(&other.key, &other.value)
            .send()
            .await?
            .status()
            == 404
    );
    ensure!(get(first).send().await?.status() == 404);
    // 控制域签发的链接可单独用于当前沙箱的 envd 域名，不能混入业务预览端口。
    let issued: V = https
        .post(format!("{api}/{sid}/file-links"))
        .header(&first.key, &first.value)
        .json(&json!({"method":"POST","path":"/home/user/tls.txt"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let relative = text(&issued, "relativeUrl")?;
    ensure!(issued["url"] == format!("https://api.opensandbox.test:{tls}{relative}"));
    let put = |name: &str| {
        https
            .post(format!("https://{name}:{tls}{relative}"))
            .body("report")
            .send()
    };
    ensure!(
        put(&host)
            .await
            .map_err(reqwest::Error::without_url)?
            .status()
            == 404
    );
    ensure!(
        put(&file_host)
            .await
            .map_err(reqwest::Error::without_url)?
            .status()
            == 200
    );
    println!("PASS 自定义 TLS 控制域和单文件授权，预览端口拒绝文件链接");
    ensure!(
        client()
            .http1_only()
            .build()?
            .get(&server)
            .header("e2b-traffic-access-token", &token)
            .header("Host", "other.opensandbox.test")
            .send()
            .await?
            .status()
            == 403
    );
    ensure!(
        client()
            .max_tls_version(reqwest::tls::Version::TLS_1_2)
            .build()?
            .get(&server)
            .send()
            .await
            .is_err(),
        "不应协商 TLS 1.2"
    );
    first
        .patch(
            &format!("/sandboxes/{sid}"),
            json!({"network":{"allowedPorts":[]}}),
        )
        .await?;
    for _ in 0..6 {
        ensure!(preview().send().await?.status() == 403);
    }
    let st = Store::connect(false).await?;
    let queue = st.key(&format!("queue:{{acct-demo}}:{sid}"));
    let active: i64 = redis::cmd("ZCARD")
        .arg(queue)
        .query_async(&mut st.redis.clone())
        .await?;
    ensure!(active == 0, "失败的预览应立即归还执行配额");
    for d in [&ctrl, &apps] {
        first
            .delete(&format!("/console/domains/{}", text(d, "id")?))
            .await?;
    }
    println!(
        "PASS 临时 CA 验签、SNI 和 Host 一致性、精确与通配域名、TLS 版本、跨租户拒绝、撤销端口"
    );
    Ok(())
}
