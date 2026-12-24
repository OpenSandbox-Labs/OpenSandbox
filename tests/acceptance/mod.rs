//! 独立命名空间上的端到端验收。凭据只在进程内传递，输出不包含票据或用户数据。
mod agent;
mod mail;
pub mod recovery;
use crate::{model::random, store::*};
use anyhow::{Context, ensure};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value as V, json};
use std::time::Duration;

#[derive(Clone)]
struct Api {
    base: String,
    client: Client,
    key: String,
    value: String,
    team: Option<String>,
}
impl Api {
    fn bare(api: u16) -> Self {
        Self {
            base: url(api),
            client: http(),
            key: "x-api-key".into(),
            value: String::new(),
            team: None,
        }
    }
    async fn login(api: u16, role: &str) -> anyhow::Result<Self> {
        let mut s = Self::bare(api);
        let ticket = if role == "demo" || role == "other" {
            s.value = secret(&format!("{role}.key"))?;
            s.post("/ops/tickets", json!({})).await?
        } else {
            s.value = secret("admin.key")?;
            s.key = "x-admin-key".into();
            s.post("/admin/tickets", json!({"role":role})).await?
        };
        s.value = text(&ticket, "ticket")?;
        s.key = "x-opensandbox-ticket".into();
        let token = s.post("/ops/login", json!({})).await?;
        s.expect(Method::POST, "/ops/login", json!({}), 401).await?;
        s.value = text(&token, "session")?;
        s.key = "x-opensandbox-session".into();
        Ok(s)
    }
    async fn send(&self, m: Method, path: &str, body: V) -> anyhow::Result<(StatusCode, V)> {
        let mut request = self
            .client
            .request(m, format!("{}{path}", self.base))
            .header(&self.key, &self.value);
        if let Some(team) = &self.team {
            request = request.header("x-opensandbox-team", team)
        }
        if !body.is_null() {
            request = request.json(&body);
        }
        let res = request.send().await?;
        let status = res.status();
        let data = res.bytes().await?;
        let value = if data.is_empty() {
            V::Null
        } else {
            serde_json::from_slice(&data).context("响应并非 JSON")?
        };
        Ok((status, value))
    }
    async fn expect(&self, m: Method, path: &str, b: V, expected: u16) -> anyhow::Result<V> {
        let (code, res) = self.send(m, path, b).await?;
        ensure!(
            code.as_u16() == expected,
            "{path} 预期 {expected} 实际 {code}，原因 {}",
            res["reason"]
        );
        Ok(res)
    }
    async fn call(&self, m: Method, path: &str, b: V) -> anyhow::Result<V> {
        let (code, res) = self.send(m, path, b).await?;
        ensure!(
            code.is_success(),
            "{path} HTTP {code} · {} · {}",
            res["reason"],
            res["message"]
        );
        Ok(res)
    }
    async fn post(&self, path: &str, b: V) -> anyhow::Result<V> {
        self.call(Method::POST, path, b).await
    }
    async fn patch(&self, path: &str, b: V) -> anyhow::Result<V> {
        self.call(Method::PATCH, path, b).await
    }
    async fn get(&self, path: &str) -> anyhow::Result<V> {
        self.call(Method::GET, path, V::Null).await
    }
    async fn delete(&self, path: &str) -> anyhow::Result<V> {
        self.call(Method::DELETE, path, V::Null).await
    }
    async fn cell(&self, sid: &str, code: &str) -> anyhow::Result<String> {
        let value = self
            .post(
                &format!("/console/sandboxes/{sid}/tool"),
                json!({"type":"python","code":code}),
            )
            .await?;
        let e = value["events"]
            .as_array()
            .and_then(|a| a.last())
            .context("代码执行缺少结果")?;
        ensure!(e["type"] == "result", "执行失败 {}", e["name"]);
        text(e, "text")
    }
    async fn instance(&self, opts: V) -> anyhow::Result<String> {
        text(&self.post("/sandboxes", opts).await?, "sandboxID")
    }
}
fn text(v: &V, k: &str) -> anyhow::Result<String> {
    Ok(v[k]
        .as_str()
        .with_context(|| format!("缺少 {k}"))?
        .to_owned())
}

pub async fn suite() -> anyhow::Result<()> {
    ensure!(
        scope().starts_with("opensandbox_test_"),
        "仅允许在隔离验收命名空间运行"
    );
    let api = api_port();
    let other_port = port("OPENSANDBOX_SECOND_PORT", 19789);
    let admin = Api::login(api, "admin").await?;
    let viewer = Api::login(api, "viewer").await?;
    let reviewer = Api::login(other_port, "reviewer").await?;
    let ops = Api::login(other_port, "ops").await?;
    let first = Api::login(api, "demo").await?;
    let second = Api::login(other_port, "demo").await?;
    let stranger = Api::login(api, "other").await?;
    // 版本路由和真实控制台边界在两个 API 上均应一致，不能凭 API Key 获取浏览器会话能力。
    for port in [api, other_port] {
        let key = Api {
            value: secret("demo.key")?,
            ..Api::bare(port)
        };
        key.get("/v2/sandboxes").await?;
        for p in [
            "password",
            "teams",
            "keys",
            "applications",
            "secrets",
            "templates",
            "domains",
            "volumes",
            "rules",
            "sandboxes/example/tool",
        ] {
            key.expect(Method::POST, &format!("/console/{p}"), json!({}), 401)
                .await?;
            for alias in ["/v2/console/", "//console/"] {
                key.expect(Method::POST, &format!("{alias}{p}"), json!({}), 404)
                    .await?;
            }
        }
    }
    println!("PASS 两个 API 节点按规范路径鉴权，API Key 不能进入控制台写接口");
    first
        .expect(Method::GET, "/admin/api/accounts", V::Null, 403)
        .await?;
    admin
        .expect(Method::GET, "/sandboxes", V::Null, 403)
        .await?;
    viewer
        .expect(Method::POST, "/admin/api/accounts", json!({}), 403)
        .await?;
    mail::suite(&admin, &viewer, &first, other_port).await?;
    println!("PASS 跨副本票据单用、工作区隔离、管理员分权和登录失效");

    for path in [
        "me",
        "monitor",
        "quota",
        "applications",
        "market",
        "templates",
        "images",
        "keys",
        "domains",
        "volumes",
        "events",
        "audit",
        "incidents",
        "sandboxes",
    ] {
        first.get(&format!("/console/{path}")).await?;
    }
    for path in [
        "me",
        "monitor",
        "accounts",
        "quotas",
        "applications",
        "pools",
        "stack",
        "requests",
        "incidents",
        "audit",
        "commands",
        "events",
    ] {
        viewer.get(&format!("/admin/api/{path}")).await?;
    }
    let token = first
        .post(
            "/console/keys",
            json!({"description":"automation","mode":"allow","cidrs":["127.0.0.1/32"]}),
        )
        .await?;
    let mut keyuser = Api {
        value: text(&token, "secret")?,
        ..Api::bare(other_port)
    };
    let id = text(&token, "id")?;
    let key_path = format!("/console/keys/{id}");
    ensure!(
        !first
            .get("/console/keys")
            .await?
            .to_string()
            .contains(&keyuser.value)
    );
    keyuser.get("/sandboxes").await?;
    let trial = keyuser
        .post("/sandboxes", json!({"envVars":{"VISIBILITY":"team"}}))
        .await?;
    let probe = || {
        keyuser
            .client
            .get(format!("{}/health", keyuser.base))
            .header("e2b-sandbox-id", trial["sandboxID"].as_str().unwrap())
            .header("x-access-token", trial["envdAccessToken"].as_str().unwrap())
            .send()
    };
    ensure!(probe().await?.status() == 200);
    first.patch(&key_path,json!({"description":"renamed", "mode":"allow","cidrs":["127.0.0.1/32"],"vpc":"","allowSecrets":false,"expiresAt":null})).await?;
    ensure!(probe().await?.status() == 200, "修改描述不能中断已有连接");
    keyuser
        .expect(Method::POST, "/ops/tickets", json!({}), 401)
        .await?;
    stranger
        .expect(Method::DELETE, &key_path, V::Null, 404)
        .await?;
    first
        .patch(&key_path, json!({"mode":"deny","cidrs":["127.0.0.1"]}))
        .await?;
    keyuser
        .expect(Method::GET, "/sandboxes", V::Null, 403)
        .await?;
    ensure!(probe().await?.status() == 404);
    let new = first.post(&format!("{key_path}/reset"), json!({})).await?;
    keyuser
        .expect(Method::GET, "/sandboxes", V::Null, 401)
        .await?;
    keyuser.value = text(&new, "secret")?;
    first
        .patch(&key_path, json!({"mode":"all","enabled":true}))
        .await?;
    keyuser.get("/sandboxes").await?;
    ensure!(probe().await?.status() == 404);
    keyuser
        .post(
            &format!("/sandboxes/{}/connect", text(&trial, "sandboxID")?),
            json!({}),
        )
        .await?;
    first
        .delete(&format!("/sandboxes/{}", text(&trial, "sandboxID")?))
        .await?;
    first.delete(&key_path).await?;
    keyuser
        .expect(Method::GET, "/sandboxes", V::Null, 401)
        .await?;
    println!("PASS 客户与运维查询、密钥摘要、CIDR、轮换、撤销与禁止提权");

    let root = "/admin/api/pools";
    let pool_list = admin.get(root).await?;
    ensure!(
        pool_list[0]["probe"]["connected"] == true,
        "本机 Docker 探测失败"
    );
    let pool = format!("{root}/pool-local");
    ops.patch(&pool, json!({"mode":"paused","reason":"预演维护"}))
        .await?;
    first
        .expect(Method::POST, "/sandboxes", json!({}), 503)
        .await?;
    admin
        .patch(
            &pool,
            json!({"mode":"ready","accounts":["acct-demo"],"reason":"白名单验证"}),
        )
        .await?;
    stranger
        .expect(Method::POST, "/sandboxes", json!({}), 503)
        .await?;
    admin
        .patch(
            &pool,
            json!({"mode":"ready","accounts":[],"reason":"恢复调度"}),
        )
        .await?;
    let pinned = first.instance(json!({"idleSeconds":600})).await?;
    let path = format!("/sandboxes/{pinned}");
    let write = format!("{path}/resources");
    admin
        .patch(&pool, json!({"mode":"draining","reason":"演练排空"}))
        .await?;
    let stopped = admin.get(root).await?;
    ensure!(stopped[0]["onlineNodes"] == 1 && stopped[0]["readyNodes"] == 0);
    first
        .expect(Method::PATCH, &write, json!({"cpuCount":2}), 503)
        .await?;
    first.patch(&write, json!({"cpuCount":0.5})).await?;
    first.post(&format!("{path}/pause"), json!({})).await?;
    admin
        .patch(
            &pool,
            json!({"mode":"ready","accounts":["acct-other"],"reason":"回收权限"}),
        )
        .await?;
    first
        .expect(Method::POST, &format!("{path}/connect"), json!({}), 503)
        .await?;
    first
        .expect(Method::PATCH, &write, json!({"diskSizeMB":96}), 503)
        .await?;
    first.delete(&path).await?;
    admin
        .patch(
            &pool,
            json!({"mode":"ready","accounts":[],"reason":"恢复调度"}),
        )
        .await?;
    let disconnected=admin.post(root,json!({"name":"无凭据外发验证","kind":"kubernetes","endpoint":"https://cluster.invalid:6443","namespace":"opensandbox","token":"not-a-real-token"})).await?;
    ensure!(disconnected["connected"] == false);
    ensure!(
        !admin
            .get(root)
            .await?
            .to_string()
            .contains("not-a-real-token")
    );
    admin
        .call(
            Method::DELETE,
            &format!("{root}/{}", text(&disconnected, "id")?),
            json!({"reason":"测试清理"}),
        )
        .await?;
    println!("PASS Docker 连接、水位采集、停调、账号授权和 Kubernetes 未授权地址拒绝");

    let team = first
        .post("/console/teams", json!({"name":"合作小组"}))
        .await?;
    let sibling = Api {
        team: Some(text(&team, "id")?),
        ..second.clone()
    };
    let apply = json!({"metric":"active","target":4,"reason":"多工具并行"});
    let quota = first.post("/console/applications", apply.clone()).await?;
    sibling
        .expect(Method::POST, "/console/applications", apply, 409)
        .await?;
    let app = format!("/admin/api/applications/{}", text(&quota, "id")?);
    let approve = json!({"status":"approved","approved":3,"review":"先增加一个运行名额"});
    ops.expect(Method::POST, &app, approve.clone(), 403).await?;
    let (x, y) = tokio::join!(
        reviewer.send(Method::POST, &app, approve.clone()),
        admin.send(Method::POST, &app, approve)
    );
    let mut codes = [x?.0.as_u16(), y?.0.as_u16()];
    codes.sort();
    ensure!(codes == [200, 409]);
    ensure!(sibling.get("/console/quota").await?["limits"]["active"].as_f64() == Some(3.));
    ensure!(
        stranger
            .get("/console/applications")
            .await?
            .as_array()
            .unwrap()
            .is_empty()
    );
    let denied = first
        .post(
            "/console/applications",
            json!({"metric":"cpuCount","target":6,"reason":"批量计算"}),
        )
        .await?;
    reviewer
        .post(
            &format!("/admin/api/applications/{}", text(&denied, "id")?),
            json!({"status":"rejected","review":"未达扩容水位"}),
        )
        .await?;
    ensure!(first.get("/console/quota").await?["limits"]["cpuCount"] == 4);
    let withdraw = first
        .post(
            "/console/applications",
            json!({"metric":"templates","target":6,"reason":"扩大模板库"}),
        )
        .await?;
    first
        .post(
            &format!("/console/applications/{}/withdraw", text(&withdraw, "id")?),
            json!({}),
        )
        .await?;
    println!("PASS 共享配额、重复申请、双 API 并发审批、部分通过、驳回与撤回");

    agent::sessions(&first, &stranger).await?;
    let volume = first
        .post("/console/volumes", json!({"name":"shared","sizeMB":32}))
        .await?;
    let vid = text(&volume, "id")?;
    let marker = random(28);
    let credential = first
        .post("/console/secrets", json!({"name":"proof","value":marker}))
        .await?;
    let tpl = first
        .post(
            "/console/templates",
            json!({"name":"tools","base":"base","cpuCount":0.5,"envVars":{"MARKER":marker},
        "startCommand":"echo opensandbox > ready","readyCommand":"test -s ready","memoryMB":256}),
        )
        .await?;
    ensure!(
        tpl["status"] == "ready",
        "模板构建失败 {}",
        tpl["lastError"]
    );
    let template = text(&tpl, "id")?;
    let opts = json!({"templateID":template,"secrets":{"TEST_SECRET":credential["id"]},
        "volumeMounts":[{"name":vid,"path":"/mnt/doc"}],"metadata":{"name":"first"}});
    let a = first.instance(opts.clone()).await?;
    let path = format!("/sandboxes/{a}");
    sibling.expect(Method::GET, &path, V::Null, 404).await?;
    stranger.expect(Method::GET, &path, V::Null, 404).await?;
    first
        .expect(
            Method::DELETE,
            &format!("/console/volumes/{vid}"),
            V::Null,
            409,
        )
        .await?;
    let x=first.cell(&a,"import os; x=41; buf=open('local','w+'); buf.write('a');buf.flush();open('/mnt/doc/value','w').write('shared');(os.environ['TEST_SECRET'],open('ready').read().strip())").await?;
    ensure!(x == format!("('{marker}', 'opensandbox')"));
    let saved = first
        .post(&format!("{path}/snapshots"), json!({"name":"encrypted"}))
        .await?;
    let db = Store::connect(false).await?;
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE strpos(doc::text,$1)>0)
        OR EXISTS(SELECT 1 FROM objects WHERE strpos(data::text,$1)>0)
        OR EXISTS(SELECT 1 FROM audit a WHERE strpos(to_jsonb(a)::text,$1)>0)",
    )
    .bind(&marker)
    .fetch_one(&db.db)
    .await?;
    ensure!(
        !found
            && !crate::engine::Engine::new()?
                .bundle(&a)
                .join("config.json")
                .exists()
    );
    ensure!(
        first
            .cell(&a, "os.environ['TEST_SECRET']==os.environ['MARKER']")
            .await?
            == "True"
    );
    first
        .delete(&format!(
            "/console/snapshots/{}",
            text(&saved, "snapshotID")?
        ))
        .await?;
    println!("PASS 快照恢复可读注入变量，PG 会话、模板、快照与审计无明文标记，OCI 配置已清除");
    let b = first
        .instance(json!({"volumeMounts":[{"name":"shared","path":"/mnt/doc","readOnly":true}]}))
        .await?;
    ensure!(first.cell(&b, "open('/mnt/doc/value').read()").await? == "'shared'");
    let blocked = first
        .post(
            &format!("/console/sandboxes/{b}/tool"),
            json!({"type":"python","code":"open('/mnt/doc/value','w')"}),
        )
        .await?;
    ensure!(blocked.to_string().contains("\"type\":\"error\""));
    let d = sibling.instance(json!({})).await?;
    second
        .expect(Method::POST, "/sandboxes", json!({}), 429)
        .await?;
    let a_info = viewer.get(&format!("/admin/api/sandboxes/{a}")).await?;
    ensure!(
        !a_info.to_string().contains(&marker)
            && a_info["envdAccessToken"].is_null()
            && a_info["envNames"].is_null()
    );
    ensure!(a_info["cpuCount"] == 0.5);
    let quota = first.get("/console/quota").await?;
    ensure!(quota["usage"]["active"] == 3 && quota["usage"]["templates"] == 1);
    let reconfig = first
        .patch(
            &format!("{path}/resources"),
            json!({"cpuCount":1.5,"diskSizeMB":128,"memoryMB":512}),
        )
        .await?;
    ensure!(reconfig["actual"]["memoryMB"] == 512);
    first
        .expect(
            Method::PATCH,
            &format!("{path}/resources"),
            json!({"cpuCount":1.0,"expected":{"cpuCount":0.5}}),
            409,
        )
        .await?;
    first.post(&format!("{path}/pause"), json!({})).await?;
    first
        .patch(&format!("{path}/resources"), json!({"diskSizeMB":80}))
        .await?;
    ensure!(
        first
            .cell(&a, "buf.write('b');buf.flush();(x+1,open('local').read())")
            .await?
            == "(42, 'ab')"
    );
    let active = viewer.get(&format!("/admin/api/sandboxes/{a}")).await?;
    let body =
        json!({"reason":"运维验证","action":"resize","memoryMB":384,"revision":active["revision"]});
    let cmd = format!("/admin/api/sandboxes/{a}/actions");
    ops.post(&cmd, body.clone()).await?;
    ops.expect(Method::POST, &cmd, body, 409).await?;
    ensure!(first.get(&path).await?["memoryMB"] == 384);
    first.delete(&path).await?;
    first.delete(&format!("/sandboxes/{b}")).await?;
    sibling.delete(&format!("/sandboxes/{d}")).await?;
    first
        .patch(&format!("/console/volumes/{vid}"), json!({"sizeMB":48}))
        .await?;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let fresh = first.instance(opts).await?;
    ensure!(first.cell(&fresh, "open('/mnt/doc/value').read()").await? == "'shared'");
    first.delete(&format!("/sandboxes/{fresh}")).await?;
    first
        .delete(&format!("/console/templates/{template}"))
        .await?;
    first.delete(&format!("/console/volumes/{vid}")).await?;
    first
        .delete(&format!("/console/secrets/{}", text(&credential, "id")?))
        .await?;
    println!(
        "PASS 模板构建、加密变量、读写卷与只读卷、跨 Team 限额、在线及暂停变配、状态延续、运维版本控制"
    );

    let web = first.instance(json!({"templateID":"web"})).await?;
    let response = first
        .post(
            &format!("/console/sandboxes/{web}/tool"),
            json!({"type":"preview","port":8000,"path":"/"}),
        )
        .await?;
    ensure!(response["status"] == 200);
    agent::tls(&first, &stranger, &web).await?;
    let rule = first
        .post(
            "/console/rules",
            json!({"name":"活动实例","metric":"active","threshold":1}),
        )
        .await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let inc = first.get("/console/incidents").await?;
    let alarm = inc
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["reason"] == rule["id"])
        .context("业务规则未触发")?;
    let alarm_id = text(alarm, "id")?;
    first
        .post(
            &format!("/console/incidents/{alarm_id}"),
            json!({"action":"ack"}),
        )
        .await?;
    first.delete(&format!("/sandboxes/{web}")).await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let inc = first.get("/console/incidents").await?;
    ensure!(
        inc.as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == alarm_id && v["state"] == "resolved")
    );
    first
        .delete(&format!("/console/rules/{}", text(&rule, "id")?))
        .await?;
    let stats = first.get("/console/monitor").await?;
    ensure!(
        !stats["samples"].as_array().unwrap().is_empty()
            && stats["usage"]["cpuSeconds"]
                .as_f64()
                .is_some_and(|n| n > 0.)
    );
    println!("PASS 内部端口预览、监控采样、实际计量、规则触发、认领和恢复");
    Ok(())
}

pub async fn kube_test() -> anyhow::Result<()> {
    ensure!(scope().starts_with("opensandbox_test_"), "仅隔离测试");
    let path = std::path::PathBuf::from(std::env::var("OPENSANDBOX_KUBE_TEST")?);
    let ca = std::fs::read_to_string(path.join("ca"))?;
    let raw = std::fs::read_to_string(path.join("tokens"))?;
    let reader = raw.lines().nth(1).unwrap().split(',').next().unwrap();
    let admin = Api::login(api_port(), "admin").await?;
    let result = admin
        .post(
            "/admin/api/pools",
            json!({"kind":"kubernetes","name":"隔离测试集群",
        "endpoint":"https://127.0.0.1:19643","namespace":"default","ca":ca,"token":reader}),
        )
        .await?;
    ensure!(
        result["connected"] == true,
        "集群探测失败 {}",
        result["message"]
    );
    ensure!(result["nodes"] == 0 && result["pods"] == 0);
    let key = text(&result, "id")?;
    let list = admin.get("/admin/api/pools").await?;
    ensure!(!list.to_string().contains(reader));
    let tenant = Api::login(api_port(), "demo").await?;
    tenant
        .expect(Method::POST, "/sandboxes", json!({"poolID":key}), 503)
        .await?;
    admin
        .patch(
            &format!("/admin/api/pools/{key}"),
            json!({"token":random(30),"reason":"过期令牌验证"}),
        )
        .await?;
    let invalid = admin
        .post(&format!("/admin/api/pools/{key}/check"), json!({}))
        .await?;
    ensure!(invalid["connected"] == false);
    println!(
        "PASS kube-apiserver TLS + RBAC 只读节点与 Pod 列表，零执行节点拒绝调度，轮换错误令牌后探测失败"
    );
    Ok(())
}

pub async fn clean() -> anyhow::Result<()> {
    let ns = scope();
    ensure!(
        ns.starts_with("opensandbox_test_") && ns.len() > "opensandbox_test_".len() + 4,
        "不能清理服务命名空间"
    );
    let db = Store::connect(false).await?;
    // 清理整个命名空间前，必须持有每个已建工作目录的锁。不能因默认节点已退出而删掉另一节点的数据。
    let mut leases = Vec::new();
    let workers = run_root().join("worker");
    if workers.is_dir() {
        for entry in std::fs::read_dir(workers)? {
            let entry = entry?;
            ensure!(entry.file_type()?.is_dir(), "测试节点目录异常");
            let node = entry.file_name();
            let e = crate::engine::Engine::for_node(node.to_str().context("节点名称无效")?)?;
            let lease = std::fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(e.root.join("node.lock"))?;
            lease.try_lock()?;
            ensure!(e.live()?.is_empty(), "测试节点仍有进程，拒绝移除目录");
            leases.push(lease);
        }
    }
    for file in walkdir::WalkDir::new(run_root())
        .min_depth(1)
        .same_file_system(true)
        .follow_links(false)
    {
        let file = file?;
        ensure!(!crate::disk::mounted(file.path()), "存在测试挂载点");
    }
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    ensure!(
        !mounts.contains(&format!("{}/", run_root().display())),
        "测试挂载尚未退出"
    );
    sqlx::query(&format!("DROP SCHEMA {ns} CASCADE"))
        .execute(&db.db)
        .await?;
    crate::disk::remove(&run_root())?;
    Ok(())
}
