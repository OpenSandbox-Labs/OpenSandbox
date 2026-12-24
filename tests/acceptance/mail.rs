//! 隔离测试只投递到本机临时 SMTP 服务，测试验证码不写日志、不落盘，浏览器和 SDK 都不设万能验证码。
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};

pub struct Inbox {
    mail: mpsc::Receiver<String>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Inbox {
    fn drop(&mut self) {
        self.task.abort()
    }
}
async fn smtp(stream: TcpStream, sink: mpsc::Sender<String>) -> anyhow::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    write.write_all(b"220 localhost ESMTP\r\n").await?;
    while let Some(line) = lines.next_line().await? {
        let reply = match line.split_ascii_whitespace().next() {
            Some("EHLO" | "HELO") => "250-localhost\r\n250 8BITMIME\r\n",
            Some("MAIL" | "RCPT" | "NOOP" | "RSET") => "250 ok\r\n",
            Some("DATA") => {
                write.write_all(b"354 end with dot\r\n").await?;
                let mut msg = String::new();
                while let Some(line) = lines.next_line().await? {
                    if line == "." {
                        break;
                    }
                    ensure!(msg.len() < 16000);
                    msg.push_str(&line);
                    msg.push('\n')
                }
                sink.send(msg).await?;
                "250 accepted\r\n"
            }
            Some("QUIT") => {
                write.write_all(b"221 bye\r\n").await?;
                break;
            }
            _ => "500 unknown\r\n",
        };
        write.write_all(reply.as_bytes()).await?;
    }
    Ok(())
}
impl Inbox {
    pub async fn start() -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port("OPENSANDBOX_TEST_SMTP", 0))).await?;
        let (tx, mail) = mpsc::channel(16);
        let task = tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let sink = tx.clone();
                tokio::spawn(async move {
                    let _ = timeout(Duration::from_secs(12), smtp(s, sink)).await;
                });
            }
        });
        Ok(Self { mail, task })
    }
    pub async fn challenge(&mut self, api: &Api, email: &str) -> anyhow::Result<V> {
        let r = api
            .post("/console/login/code", json!({"email":email}))
            .await?;
        ensure!(r.get("code").is_none() && r["resendAfter"] == 60 && r["expiresIn"] == 300);
        let msg = timeout(Duration::from_secs(4), self.mail.recv())
            .await?
            .context("缺少 SMTP 信件")?;
        let (header, body) = msg.split_once("\n\n").context("SMTP 报文格式异常")?;
        ensure!(
            header
                .to_lowercase()
                .contains(&format!("to: {}", email.to_ascii_lowercase()))
        );
        let data = if header
            .to_ascii_lowercase()
            .contains("content-transfer-encoding: base64")
        {
            String::from_utf8(B64.decode(body.replace('\n', ""))?)?
        } else {
            body.to_string()
        };
        let code = data
            .lines()
            .map(str::trim)
            .find(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()))
            .context("未收到六位验证码")?;
        Ok(json!({"email":email,"code":code,"challengeID":r["challengeID"]}))
    }
}
fn client(port: u16, login: &V) -> anyhow::Result<Api> {
    Ok(Api {
        key: "x-opensandbox-session".into(),
        value: text(login, "session")?,
        ..Api::bare(port)
    })
}
pub(super) async fn suite(
    admin: &Api,
    viewer: &Api,
    first: &Api,
    second_port: u16,
) -> anyhow::Result<()> {
    let mut inbox = Inbox::start().await?;
    let api = api_port();
    let a = Api::bare(api);
    let b = Api::bare(second_port);
    let settings = "/admin/api/mailer";
    let endpoint = "/console/login";
    let request = "/console/login/code";
    let email = "member@example.test";
    let sender = "sandbox@example.test";
    viewer.expect(Method::GET, settings, V::Null, 403).await?;
    a.expect(Method::POST, request, json!({"email":email}), 503)
        .await?;
    let pass = random(8);
    let cfg = admin
        .call(
            Method::PUT,
            settings,
            json!({"email":sender,"appPassword":pass}),
        )
        .await?;
    ensure!(
        cfg["configured"] == true
            && cfg.get("_sealed").is_none()
            && !admin.get(settings).await?.to_string().contains(&pass)
    );
    let st = Store::connect(false).await?;
    let doc: V = sqlx::query_scalar("SELECT data FROM settings WHERE name='mailer'")
        .fetch_one(&st.db)
        .await?;
    ensure!(!doc.to_string().contains(&pass));
    admin
        .expect(
            Method::PUT,
            settings,
            json!({"email":sender,"appPassword":"too-short"}),
            400,
        )
        .await?;
    admin.post("/admin/api/mailer/test", json!({})).await?;
    ensure!(
        timeout(Duration::from_secs(3), inbox.mail.recv())
            .await?
            .context("测试信未送达")?
            .contains(sender)
    );
    a.expect(
        Method::POST,
        request,
        json!({"email":"x\r\nbcc: member@example.test"}),
        400,
    )
    .await?;
    a.expect(
        Method::POST,
        endpoint,
        json!({"login":"demo","password":"obsolete"}),
        400,
    )
    .await?;
    let old = inbox.challenge(&a, "revoked@example.test").await?;
    admin.delete(settings).await?;
    b.expect(Method::POST, endpoint, old.clone(), 401).await?;
    admin
        .call(
            Method::PUT,
            settings,
            json!({"email":sender,"appPassword":pass}),
        )
        .await?;
    b.expect(Method::POST, endpoint, old, 401).await?;
    println!("PASS 停用发件配置及使用原配置重新启用后拒绝旧验证码");
    let bad = inbox.challenge(&a, "wrong@example.test").await?;
    let wrong = if bad["code"] == "000000" {
        "111111"
    } else {
        "000000"
    };
    let mut invalid = bad.clone();
    invalid["code"] = json!(wrong);
    for _ in 0..5 {
        a.expect(Method::POST, endpoint, invalid.clone(), 401)
            .await?;
    }
    b.expect(Method::POST, endpoint, bad, 401).await?;
    let email2 = "owner@example.test";
    let owner = admin
        .post(
            "/admin/api/accounts",
            json!({"email":email2,"title":"验收账号"}),
        )
        .await?;
    let login = inbox.challenge(&a, email2).await?;
    let u = client(second_port, &b.post(endpoint, login).await?)?;
    ensure!(u.get("/console/me").await?["account"]["login"] == email2);
    let acct = format!("/admin/api/accounts/{}", text(&owner, "account")?);
    admin
        .patch(&acct, json!({"action":"block","reason":"控制新增"}))
        .await?;
    u.expect(Method::POST, "/sandboxes", json!({}), 403).await?;
    admin
        .patch(&acct, json!({"action":"unblock","reason":"恢复服务"}))
        .await?;
    admin
        .patch(&acct, json!({"action":"revoke","reason":"撤销会话"}))
        .await?;
    u.expect(Method::GET, "/console/me", V::Null, 401).await?;
    let expired = first
        .post("/console/members", json!({"email":email,"role":"viewer"}))
        .await?;
    let old_id = text(&expired, "id")?;
    ensure!(st.ns.starts_with("opensandbox_test_"));
    sqlx::query(
        "UPDATE workspace_members SET created=created-604801 WHERE id=$1 AND accepted IS NULL",
    )
    .bind(&old_id)
    .execute(&st.db)
    .await?;
    let remind = format!("/console/members/{old_id}/remind");
    first.expect(Method::POST, &remind, json!({}), 404).await?;
    let listed = first.get("/console/members").await?;
    ensure!(listed[0]["expired"] == true);
    let invite = first
        .post(
            "/console/members",
            json!({"email":email,"role":"editor","notify":true}),
        )
        .await?;
    let mid = text(&invite, "id")?;
    ensure!(mid != old_id && invite["delivery"]["status"] == "smtp_accepted");
    let msg = timeout(Duration::from_secs(6), inbox.mail.recv())
        .await?
        .context("未收到邀请邮件")?;
    ensure!(msg.contains(email) && !msg.contains(&mid) && !msg.contains(&pass));
    first
        .expect(
            Method::POST,
            &format!("/console/members/{mid}/remind"),
            json!({}),
            429,
        )
        .await?;
    let revoked = first
        .post(
            "/console/members",
            json!({"email":"withdraw@portal.test","role":"viewer"}),
        )
        .await?;
    let revoked_id = text(&revoked, "id")?;
    first
        .delete(&format!("/console/members/{revoked_id}"))
        .await?;
    first
        .expect(
            Method::POST,
            &format!("/console/members/{revoked_id}/remind"),
            json!({}),
            404,
        )
        .await?;
    println!("PASS 本地 SMTP 邀请通知、重复提醒限流、七天到期换号与撤回失效");
    first
        .expect(
            Method::POST,
            "/console/members",
            json!({"email":email,"role":"editor"}),
            409,
        )
        .await?;
    let code = inbox.challenge(&a, "Member@Example.Test").await?;
    b.expect(Method::POST, request, json!({"email":email}), 429)
        .await?;
    let mut other = code.clone();
    other["email"] = json!("different@example.test");
    b.expect(Method::POST, endpoint, other, 401).await?;
    let (left, right) = tokio::join!(
        a.send(Method::POST, endpoint, code.clone()),
        b.send(Method::POST, endpoint, code)
    );
    let (x, y) = (left?, right?);
    ensure!(
        (x.0 == 200 && y.0 == 401) || (x.0 == 401 && y.0 == 200),
        "同一验证码只能消费一次"
    );
    let personal = client(second_port, if x.0 == 200 { &x.1 } else { &y.1 })?;
    let info = personal.get("/console/me").await?;
    ensure!(
        info["email"] == email && info["access"] == "owner" && info["invitations"][0]["id"] == mid
    );
    ensure!(personal.get("/console/quota").await?["limits"]["active"] == 2);
    println!(
        "PASS SMTP 实际投递、发件密文、邮箱首登开通、拒绝重放和重复发送、五次错误作废、两 API 单次兑换、撤销会话"
    );
    let member = Api {
        team: Some("demo".into()),
        ..personal.clone()
    };
    member
        .expect(Method::GET, "/console/me", V::Null, 404)
        .await?;
    let path = format!("/console/invitations/{mid}");
    first
        .expect(Method::POST, &path, json!({"accept":true}), 404)
        .await?;
    personal
        .expect(
            Method::POST,
            &format!("/console/invitations/{old_id}"),
            json!({"accept":true}),
            404,
        )
        .await?;
    personal.post(&path, json!({"accept":true})).await?;
    first
        .expect(
            Method::POST,
            &format!("/console/members/{mid}/remind"),
            json!({}),
            404,
        )
        .await?;
    personal
        .expect(Method::POST, &path, json!({"accept":true}), 404)
        .await?;
    let m = member.get("/console/me").await?;
    ensure!(m["access"] == "editor" && m["teams"].as_array().unwrap().len() == 2);
    member
        .expect(
            Method::POST,
            "/console/templates/example/prewarm/scale",
            json!({"replicas":0}),
            403,
        )
        .await?;
    member
        .expect(
            Method::PATCH,
            "/console/teams/demo/quota",
            json!({"limits":{"active":0}}),
            403,
        )
        .await?;
    member
        .expect(Method::GET, "/console/quota", V::Null, 403)
        .await?;
    let budget = member.get("/console/teams/demo/quota").await?;
    ensure!(
        budget["id"] == "demo"
            && budget.get("teams").is_none()
            && budget["usage"].get("heldActive").is_none()
    );
    member
        .expect(Method::GET, "/console/teams/other/quota", V::Null, 403)
        .await?;
    // 协作者共享同一份工作区配额，但没有修改配额和查看整个账号的权限。
    first
        .patch("/console/teams/demo/quota", json!({"limits":{"active":0}}))
        .await?;
    member
        .expect(Method::POST, "/sandboxes", json!({}), 429)
        .await?;
    first
        .patch(
            "/console/teams/demo/quota",
            json!({"limits":{"active":null}}),
        )
        .await?;
    member
        .expect(
            Method::PUT,
            "/console/billing/budget",
            json!({"amount":1}),
            403,
        )
        .await?;
    for denied in [
        "keys",
        "members",
        "applications",
        "teams",
        "secrets",
        "domains",
    ] {
        member
            .expect(Method::POST, &format!("/console/{denied}"), json!({}), 403)
            .await?;
    }
    private_sessions(first, &member, second_port).await?;
    let secret = first
        .post(
            "/console/secrets",
            json!({"name":"protected-marker","value":random(12)}),
        )
        .await?;
    let protected = json!({"secrets":{"IDENTITY":secret["id"]}});
    let restricted = first.instance(protected.clone()).await?;
    member
        .expect(Method::POST, "/sandboxes", protected.clone(), 403)
        .await?;
    member
        .expect(
            Method::POST,
            &format!("/console/sandboxes/{restricted}/tool"),
            json!({"type":"shell","code":"true"}),
            403,
        )
        .await?;
    member
        .expect(
            Method::POST,
            &format!("/sandboxes/{restricted}/fork"),
            json!({}),
            403,
        )
        .await?;
    let point = first
        .post(&format!("/sandboxes/{restricted}/snapshots"), json!({}))
        .await?;
    member
        .expect(
            Method::POST,
            "/sandboxes",
            json!({"templateID":point["id"]}),
            403,
        )
        .await?;
    let token = first
        .post("/console/keys", json!({"description":"temporary"}))
        .await?;
    let token_path = format!("/console/keys/{}", text(&token, "id")?);
    let service = Api {
        value: text(&token, "secret")?,
        ..Api::bare(second_port)
    };
    service
        .expect(Method::POST, "/sandboxes", protected, 403)
        .await?;
    let connect = format!("/sandboxes/{restricted}/connect");
    service
        .expect(Method::POST, &connect, json!({}), 403)
        .await?;
    first
        .patch(&token_path, json!({"allowSecrets":true}))
        .await?;
    let privileged = service.post(&connect, json!({})).await?;
    let authorized = || {
        a.client
            .get(format!("{}/health", a.base))
            .header("e2b-sandbox-id", &restricted)
            .header(
                "x-access-token",
                privileged["envdAccessToken"].as_str().unwrap(),
            )
            .send()
    };
    ensure!(authorized().await?.status() == 200);
    first
        .patch(&token_path, json!({"allowSecrets":false}))
        .await?;
    ensure!(authorized().await?.status() == 404);
    first
        .patch(&token_path, json!({"allowSecrets":true}))
        .await?;
    ensure!(authorized().await?.status() == 404);
    first.delete(&token_path).await?;
    first.delete(&format!("/sandboxes/{restricted}")).await?;
    first
        .delete(&format!("/console/snapshots/{}", text(&point, "id")?))
        .await?;
    first
        .delete(&format!("/console/secrets/{}", text(&secret, "id")?))
        .await?;
    println!("PASS 成员密文隔离、受保护实例和快照、服务密钥显式授权及二次授权不复活旧令牌");
    let session = member.post("/sandboxes", json!({})).await?;
    let sid = text(&session, "sandboxID")?;
    // 执行权限不包含转授，即使是本人刚创建的实例也不能签发工作区密钥。
    let debug = format!("/console/sandboxes/{sid}/debug-key");
    member.expect(Method::POST, &debug, json!({}), 403).await?;
    ensure!(member.cell(&sid, "x=3; x").await? == "3");
    ensure!(first.cell(&sid, "x+1").await? == "4");
    personal
        .expect(Method::GET, &format!("/sandboxes/{sid}"), V::Null, 404)
        .await?;
    let probe = || {
        a.client
            .get(format!("{}/health", a.base))
            .header("e2b-sandbox-id", &sid)
            .header(
                "x-access-token",
                session["envdAccessToken"].as_str().unwrap(),
            )
            .send()
    };
    ensure!(probe().await?.status() == 200);
    let file_links = format!("/sandboxes/{sid}/file-links");
    let issued = member
        .post(
            &file_links,
            json!({"method":"POST","path":"/home/user/team.txt"}),
        )
        .await?;
    let relative = text(&issued, "relativeUrl")?;
    let upload = || {
        a.client
            .post(format!("{}{relative}", a.base))
            .body("team")
            .send()
    };
    ensure!(upload().await?.status() == 200);
    let cmd = first
        .post(
            &format!("/console/sandboxes/{sid}/tool"),
            json!({"type":"background","code":"sleep 1.5; printf owner-only"}),
        )
        .await?;
    let selector = json!({"process":{"pid":cmd["pid"]}}).to_string();
    let mut payload = vec![0];
    payload.extend_from_slice(&(selector.len() as u32).to_be_bytes());
    payload.extend_from_slice(selector.as_bytes());
    let mut stream = b
        .client
        .post(format!("{}/process.Process/Connect", b.base))
        .header("e2b-sandbox-id", &sid)
        .header(
            "x-access-token",
            session["envdAccessToken"].as_str().unwrap(),
        )
        .header("content-type", "application/connect+json")
        .body(payload)
        .send()
        .await?
        .error_for_status()?;
    ensure!(stream.chunk().await?.is_some());
    let grant = format!("/console/members/{mid}");
    first.patch(&grant, json!({"role":"viewer"})).await?;
    ensure!(probe().await?.status() == 404);
    ensure!(upload().await?.status() == 404);
    member
        .expect(
            Method::POST,
            &file_links,
            json!({"method":"GET","path":"/home/user/team.txt"}),
            403,
        )
        .await?;
    member
        .expect(Method::GET, "/artifacts", V::Null, 403)
        .await?;
    member
        .expect(
            Method::GET,
            &format!("/sandboxes/{sid}/files?path=team.txt"),
            V::Null,
            403,
        )
        .await?;
    let after = timeout(Duration::from_secs(7), stream.bytes()).await??;
    ensure!(after.is_empty(), "撤销后仍有输出帧");
    let final_log = first
        .get(&format!("/sandboxes/{sid}/commands/{}/logs", cmd["pid"]))
        .await?;
    ensure!(final_log["stdout"] == B64.encode("owner-only") && final_log["exitCode"] == 0);
    println!("PASS 两个 API 间工作区降级实时切断存量命令流，保留任务与所有者输出");
    member.get("/console/billing").await?;
    member
        .expect(
            Method::PUT,
            "/console/billing/budget",
            json!({"amount":1}),
            403,
        )
        .await?;
    member.get("/console/sandboxes").await?;
    member.expect(Method::POST, &debug, json!({}), 403).await?;
    member
        .expect(
            Method::POST,
            &format!("/console/sandboxes/{sid}/tool"),
            json!({"type":"shell","code":"true"}),
            403,
        )
        .await?;
    member
        .expect(Method::GET, &format!("/sandboxes/{sid}"), V::Null, 403)
        .await?;
    first.patch(&grant, json!({"role":"editor"})).await?;
    ensure!(upload().await?.status() == 404);
    println!("PASS 成员降级和重新授权均不能复活原上传链接，查看者无法读取文件或交付物");
    ensure!(probe().await?.status() == 404);
    first.delete(&grant).await?;
    member
        .expect(Method::GET, "/console/billing", V::Null, 404)
        .await?;
    member
        .expect(Method::GET, "/console/me", V::Null, 404)
        .await?;
    personal.get("/console/me").await?;
    first.delete(&format!("/sandboxes/{sid}")).await?;
    admin.delete(settings).await?;
    println!(
        "PASS 邮箱邀请与接受、跨工作区隔离、所有者和协作者共享实例、只读降级、撤权与旧令牌失效"
    );
    Ok(())
}

// 同一工作区的独占身份不能用所有者、不同 API Key 或恢复快照绕开。
async fn private_sessions(first: &Api, member: &Api, second_port: u16) -> anyhow::Result<()> {
    first
        .expect(
            Method::POST,
            "/sandboxes",
            json!({"visibility":"public"}),
            400,
        )
        .await?;
    let private = member
        .post(
            "/sandboxes",
            json!({"visibility":"private","metadata":{"name":"draft"}}),
        )
        .await?;
    let sid = text(&private, "sandboxID")?;
    let path = format!("/sandboxes/{sid}");
    ensure!(private["visibility"] == "private");
    ensure!(member.cell(&sid, "draft=37;draft").await? == "37");
    let snap = member
        .post(&format!("{path}/snapshots"), json!({"name":"only-mine"}))
        .await?;
    let uid = text(&snap, "id")?;
    let restore = json!({"templateID":uid});
    let sref = format!("/snapshots/{uid}");
    for route in [
        "/sandboxes",
        "/console/sandboxes",
        "/snapshots",
        "/console/snapshots",
    ] {
        let forbidden = first.get(route).await?.to_string();
        ensure!(
            !forbidden.contains(&sid) && !forbidden.contains(&uid),
            "列表泄露私享会话 {route}"
        );
        let mine = member.get(route).await?.to_string();
        ensure!(
            mine.contains(&sid) || mine.contains(&uid),
            "独占资源未列出 {route}"
        );
    }
    for route in [&path, &sref] {
        for method in [Method::GET, Method::DELETE] {
            first.expect(method, route, V::Null, 404).await?;
        }
    }
    first
        .expect(Method::POST, &format!("{path}/connect"), json!({}), 404)
        .await?;
    first
        .expect(Method::POST, "/sandboxes", restore.clone(), 404)
        .await?;
    member
        .expect(
            Method::POST,
            "/sandboxes",
            json!({"templateID":uid,"visibility":"workspace"}),
            400,
        )
        .await?;
    member.delete(&path).await?;
    let branch = member.post("/sandboxes", restore).await?;
    let sid = text(&branch, "sandboxID")?;
    ensure!(branch["visibility"] == "private" && member.cell(&sid, "draft+5").await? == "42");
    first
        .expect(Method::GET, &format!("/sandboxes/{sid}"), V::Null, 404)
        .await?;
    member.delete(&format!("/sandboxes/{sid}")).await?;
    member.delete(&sref).await?;
    let owner = first.instance(json!({"visibility":"private"})).await?;
    let another = Api::login(second_port, "demo").await?;
    ensure!(another.cell(&owner, "21*2").await? == "42");
    let machine = Api {
        value: secret("demo.key")?,
        ..Api::bare(second_port)
    };
    let path = format!("/sandboxes/{owner}");
    for peer in [member, &machine] {
        peer.expect(Method::GET, &path, V::Null, 404).await?;
    }
    another.delete(&path).await?;
    let session = machine
        .post("/sandboxes", json!({"visibility":"private"}))
        .await?;
    let id = text(&session, "sandboxID")?;
    let req = machine
        .client
        .get(format!("{}/health", machine.base))
        .header("e2b-sandbox-id", &id)
        .header("x-access-token", text(&session, "envdAccessToken")?)
        .send()
        .await?;
    ensure!(req.status() == 200);
    let path = format!("/sandboxes/{id}");
    first.expect(Method::GET, &path, V::Null, 404).await?;
    machine.delete(&path).await?;
    println!(
        "PASS 私享会话绑定创建者、同账号跨登录与 API Key 分离、控制台和 SDK 目录隔离、恢复保持原权限"
    );
    Ok(())
}
