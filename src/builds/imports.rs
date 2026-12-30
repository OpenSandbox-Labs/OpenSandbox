//! 工作区镜像导入。API 不持有宿主运行权限，Worker 经节点池授权后领取，试跑沿用模板构建事务。
use super::{policy, registry, seed};
use crate::artifact;
mod uploads;
use crate::{
    auth,
    gateway::Call,
    model::*,
    pools, resources,
    store::{Store, audit_tx, home},
};
use serde_json::{Value as V, json};
use sqlx::Row;
use std::{process::Command, time::Duration};

pub fn enabled() -> bool {
    // 验签节点既不上报仓库导入能力，也不领取含有租户凭据的构建任务。
    crate::distribution::publisher()
        && std::env::var("OPENSANDBOX_IMAGE_IMPORT").as_deref() != Ok("0")
}
pub fn authorize(u: &User) -> Result<()> {
    if u.owner() || (u.role == "api" && u.key_scope.is_none() && u.mcp_tools.is_none()) {
        Ok(())
    } else {
        Err(Fault::denied())
    }
}

async fn credential(c: &Call, uid: Option<&str>) -> Result<V> {
    if !c.user.secret_access() {
        return Err(Fault::denied());
    }
    let team = &c.user.team;
    let mut tx = c.st.db.begin().await?;
    let (action, result) = if let Some(uid) = uid {
        sqlx::query("DELETE FROM registry_credentials WHERE team=$1 AND id=$2 RETURNING id")
            .bind(team)
            .bind(uid)
            .fetch_one(&mut *tx)
            .await?;
        ("registry.remove", json!({"id":uid}))
    } else {
        let b = c.body()?;
        let name = label(&b, "name", 48)?;
        let host = label(&b, "registry", 255)?;
        if !registries(c).await?.iter().any(|r| r == host) {
            return Err(Fault::bad("仓库不在节点允许列表中"));
        }
        let username = label(&b, "username", 256)?;
        if username.contains(':') {
            return Err(Fault::bad("仓库用户名不能包含冒号"));
        }
        let password = label(&b, "password", 8192)?;
        let uid = id("cred");
        let secret = pools::seal(
            &c.st,
            &format!("registry:{team}:{host}:{uid}"),
            &json!([username, password]).to_string(),
        )?;
        sqlx::query(
            "INSERT INTO registry_credentials(id,team,name,registry,secret) VALUES($1,$2,$3,$4,$5)",
        )
        .bind(&uid)
        .bind(team)
        .bind(name)
        .bind(host)
        .bind(secret)
        .execute(&mut *tx)
        .await?;
        (
            "registry.create",
            json!({"id":uid,"name":name,"registry":host}),
        )
    };
    audit_tx(
        &mut tx,
        &c.user,
        action,
        result["id"].as_str().unwrap(),
        "",
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

async fn registries(c: &Call) -> Result<Vec<String>> {
    let rules = policy::effective(&c.st, &c.user.team).await?;
    if rules["enabled"] != true {
        return Ok(vec![]);
    }
    let ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM nodes n JOIN pools p ON p.id=n.pool
      WHERE n.mode='ready' AND p.mode='ready' AND n.heartbeat>$1 AND (p.accounts='[]'::jsonb OR p.accounts ? $2)
      AND jsonb_typeof(n.health#>'{placement,registries}')='array')")
      .bind(now()-15.).bind(&c.user.account).fetch_one(&c.st.db).await?;
    if !ready {
        return Ok(vec![]);
    }
    Ok(serde_json::from_value(rules["registries"].clone())?)
}

pub async fn api(c: &Call, sub: &[&str]) -> Result<V> {
    authorize(&c.user)?;
    let team = &c.user.team;
    match (c.method.as_str(), sub) {
        ("POST", ["credentials"]) => credential(c, None).await,
        ("DELETE", ["credentials", uid]) => credential(c, Some(uid)).await,
        ("GET", []) => {
            let hosts = registries(c).await?;
            let rules = policy::effective(&c.st, team).await?;
            let jobs: Vec<V> = sqlx::query_scalar(
                "SELECT state FROM image_imports WHERE team=$1 ORDER BY created DESC LIMIT 50",
            )
            .bind(team)
            .fetch_all(&c.st.db)
            .await?;
            let creds: Vec<V> = if c.user.secret_access() {
                sqlx::query_scalar("SELECT jsonb_build_object('id',id,'name',name,'registry',registry) FROM registry_credentials WHERE team=$1 ORDER BY name")
                .bind(team).fetch_all(&c.st.db).await?
            } else {
                vec![]
            };
            Ok(
                json!({"policy":rules,"multipart":artifact::enabled(),"enabled":!hosts.is_empty(),"registries":hosts,"jobs":jobs,"credentials":creds}),
            )
        }
        ("GET", [uid]) => Ok(sqlx::query_scalar(
            "SELECT state FROM image_imports WHERE team=$1 AND id=$2",
        )
        .bind(team)
        .bind(uid)
        .fetch_one(&c.st.db)
        .await?),
        ("GET", [uid, "memory"]) => {
            let tpl:String=sqlx::query_scalar("SELECT state->>'templateID' FROM image_imports WHERE team=$1 AND id=$2 AND state ? 'templateID'").bind(team).bind(uid).fetch_one(&c.st.db).await?;
            seed::memory(c, &tpl).await
        }
        ("POST", []) => submit(c, c.body()?, false, None).await,
        ("POST", ["uploads"]) if artifact::enabled() => {
            let mut b = c.body()?;
            let size = b
                .as_object_mut()
                .unwrap()
                .remove("size")
                .and_then(|n| n.as_u64())
                .filter(|v| *v > 0)
                .ok_or_else(|| Fault::bad("归档大小无效"))?;
            submit(c, b, true, Some(size)).await
        }
        ("POST", ["uploads", uid, "complete"]) if artifact::enabled() => {
            uploads::finish(c, uid, false).await
        }
        ("DELETE", ["uploads", uid]) if artifact::enabled() => uploads::finish(c, uid, true).await,
        ("POST", ["upload"]) => {
            if c.raw.is_empty() {
                return Err(Fault::bad("请上传单镜像 Docker save 归档"));
            }
            let mut b = json!({});
            for (key, v) in &c.query {
                b[key] = if matches!(
                    key.as_str(),
                    "snapshot" | "cpuCount" | "memoryMB" | "diskSizeMB" | "prewarm"
                ) {
                    serde_json::from_str(v)?
                } else {
                    json!(v)
                };
            }
            submit(c, b, true, None).await
        }
        ("POST", [uid, op @ ("retry" | "check" | "stop")]) => requeue(c, uid, op).await,
        _ => Err(Fault::absent()),
    }
}

async fn budget(tx: &mut crate::store::Tx<'_>, team: &str, rules: &V) -> Result<()> {
    sqlx::query("SELECT id FROM teams WHERE id=$1 FOR UPDATE")
        .bind(team)
        .execute(&mut **tx)
        .await?;
    let busy:bool=sqlx::query_scalar("SELECT (SELECT count(*) FROM audit WHERE team=$1 AND ts>$2 AND (action='template.import' OR (action='template.import.action' AND detail IN ('retry','check')))) >= $3 OR (SELECT count(*) FROM image_imports WHERE team=$1 AND state->>'status' IN ('queued','building','uploading'))>=$4")
        .bind(team).bind(now()-86400.).bind(rules["daily"].as_i64()).bind(rules["concurrency"].as_i64()).fetch_one(&mut **tx).await?;
    if busy {
        return Err(Fault::conflict("已达到工作区镜像导入并发或每日配额"));
    }
    Ok(())
}

async fn submit(c: &Call, mut b: V, upload: bool, size: Option<u64>) -> Result<V> {
    if b.as_object()
        .ok_or_else(|| Fault::bad("需要镜像参数"))?
        .keys()
        .any(|k| {
            !matches!(
                k.as_str(),
                "name"
                    | "image"
                    | "cpuCount"
                    | "memoryMB"
                    | "diskSizeMB"
                    | "initCommand"
                    | "startCommand"
                    | "readyCommand"
                    | "snapshot"
                    | "prewarm"
                    | "autoUpdate"
                    | "credentialID"
                    | "description"
            )
        })
    {
        return Err(Fault::bad("不支持的镜像导入参数"));
    }
    let title = name(label(&b, "name", 48)?)?.to_string();
    Shape::default().patch(&b)?;
    int(&b["prewarm"], 0, 0, 2)?;
    for key in ["snapshot", "autoUpdate"] {
        if b.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(Fault::bad("snapshot 和 autoUpdate 必须为布尔值"));
        }
    }
    for key in ["initCommand", "readyCommand", "startCommand"] {
        if b.get(key)
            .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > 4096))
        {
            return Err(Fault::bad("命令必须是 4 KiB 以内的字符串"));
        }
    }
    let hosts = registries(c).await?;
    if hosts.is_empty() {
        return Err(Fault::conflict("没有启用镜像导入的可用 Worker"));
    }
    if upload {
        if b.get("image").is_some() || b.get("credentialID").is_some() || b["autoUpdate"] == true {
            return Err(Fault::bad("本地归档不能设置远端镜像、凭证或自动更新"));
        }
        b["image"] = json!("docker-save");
    } else {
        let (host, image) = registry::parse(label(&b, "image", 512)?)
            .map_err(|_| Fault::bad("无效的 Registry 镜像引用"))?;
        if !hosts.contains(&host) {
            return Err(Fault::bad("仓库未获节点授权"));
        }
        if b["autoUpdate"] == true && image.contains('@') {
            return Err(Fault::bad("固定摘要不能自动跟踪更新"));
        }
        if let Some(cred) = b.get("credentialID") {
            if !c.user.secret_access() {
                return Err(Fault::denied());
            }
            sqlx::query(
                "SELECT id FROM registry_credentials WHERE team=$1 AND id=$2 AND registry=$3",
            )
            .bind(&c.user.team)
            .bind(cred.as_str())
            .bind(&host)
            .fetch_one(&c.st.db)
            .await?;
        }
        b["registry"] = json!(host);
        b["image"] = json!(image);
    }
    let rules = policy::effective(&c.st, &c.user.team).await?;
    if let Some(n) = size {
        uploads::check_size(&rules, n)?;
    }
    let uid = id("imp");
    let ts = now();
    let mut state = json!({"id":uid,"name":title,"image":b["image"],"createdAt":ts,"status":"queued","stage":"queued","logs":["queued"],"autoUpdate":b["autoUpdate"]==true});
    if size.is_some() {
        state["status"] = json!("uploading");
        state["stage"] = json!("uploading");
        state["logs"] = json!(["uploading"]);
    }
    let mut tx = c.st.db.begin().await?;
    budget(&mut tx, &c.user.team, &rules).await?;
    sqlx::query("INSERT INTO image_imports(id,team,actor,issuer,ip,epoch,created,spec,state,archive,upload_size) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(&uid).bind(&c.user.team).bind(if c.user.owner(){&c.user.account}else{&c.user.actor}).bind((c.user.role=="api").then_some(&c.user.actor))
        .bind(c.ip.to_string()).bind(c.user.epoch).bind(ts).bind(b).bind(&state).bind((upload && size.is_none()).then_some(c.raw.as_ref())).bind(size.map(|n|n as i64)).execute(&mut *tx).await?;
    audit_tx(&mut tx, &c.user, "template.import", &uid, &title, &c.rid).await?;
    tx.commit().await?;
    if let Some(n) = size {
        return uploads::start(c, uid, n).await;
    }
    Ok(state)
}

async fn requeue(c: &Call, uid: &str, op: &str) -> Result<V> {
    let rules = policy::effective(&c.st, &c.user.team).await?;
    let mut tx = c.st.db.begin().await?;
    let row=sqlx::query("SELECT spec,state,(archive IS NOT NULL OR (upload_size IS NOT NULL AND upload_id IS NULL)) AS available,issuer FROM image_imports WHERE team=$1 AND id=$2 FOR UPDATE")
        .bind(&c.user.team).bind(uid).fetch_one(&mut *tx).await?;
    let mut state: V = row.get("state");
    let spec: V = row.get("spec");
    if !c.user.owner()
        && row.get::<Option<String>, _>("issuer").as_deref() != Some(c.user.actor.as_str())
    {
        return Err(Fault::denied());
    }
    if op == "stop" {
        state["autoUpdate"] = json!(false);
    } else {
        permitted(&rules, &spec)?;
        if spec["credentialID"].is_string() && !c.user.secret_access() {
            return Err(Fault::denied());
        }
        if (op == "retry" && state["status"] != "failed")
            || (op == "check" && (state["status"] != "ready" || !spec["registry"].is_string()))
        {
            return Err(Fault::conflict("当前导入状态不支持该操作"));
        }
        if !spec["registry"].is_string() && !row.get::<bool, _>("available") {
            return Err(Fault::conflict("请重新上传归档"));
        }
        budget(&mut tx, &c.user.team, &rules).await?;
        state["status"] = json!("queued");
        state["stage"] = json!("queued");
        state["logs"] = json!(["queued"]);
        state.as_object_mut().unwrap().remove("error");
    }
    sqlx::query("UPDATE image_imports SET state=$2,next_check=NULL,started=CASE WHEN $3 THEN $4 ELSE started END WHERE id=$1").bind(uid).bind(&state).bind(op!="stop").bind(now()).execute(&mut *tx).await?;
    audit_tx(&mut tx, &c.user, "template.import.action", uid, op, &c.rid).await?;
    tx.commit().await?;
    Ok(state)
}

async fn progress(st: &Store, uid: &str, stage: &str, extra: V) -> anyhow::Result<()> {
    // 只写枚举化事件，不持久化镜像拉取工具输出、凭证或第三方错误正文。
    sqlx::query("UPDATE image_imports SET state=state||$2::jsonb||jsonb_build_object('stage',$3::text,'logs',(state->'logs')||jsonb_build_array($3::text)) WHERE id=$1 AND state->>'status'='building' RETURNING id")
        .bind(uid).bind(extra).bind(stage).fetch_one(&st.db).await?;
    Ok(())
}

async fn context(st: &Store, row: &sqlx::postgres::PgRow) -> anyhow::Result<Call> {
    let team: &str = row.get("team");
    let ip = row.get::<&str, _>("ip").parse()?;
    let user = if let Some(issuer) = row.get::<Option<&str>, _>("issuer") {
        let mut u = auth::issuer_user(st, team, issuer, ip).await?;
        u.role = "api".into();
        u
    } else {
        let mut u = auth::user(st, team, row.get("actor"), "tenant").await?;
        anyhow::ensure!(u.account == u.actor);
        u.access = "owner".into();
        u.principal = u.account.clone();
        u.principal_epoch = u.epoch;
        u
    };
    authorize(&user)?;
    anyhow::ensure!(user.epoch == row.get::<i32, _>("epoch"));
    Ok(Call {
        st: st.clone(),
        user,
        method: "POST".into(),
        path: "/console/templates".into(),
        raw: Default::default(),
        query: Default::default(),
        headers: Default::default(),
        rid: row.get("id"),
        arrived: now(),
        ip,
        sid: String::new(),
        share: None,
        file_link: None,
        api_host: None,
    })
}

async fn credentials(c: &Call, spec: &V) -> anyhow::Result<Option<(String, String)>> {
    let Some(uid) = spec["credentialID"].as_str() else {
        return Ok(None);
    };
    anyhow::ensure!(c.user.secret_access());
    let host = spec["registry"].as_str().unwrap();
    let team = &c.user.team;
    let secret: Vec<u8> = sqlx::query_scalar(
        "SELECT secret FROM registry_credentials WHERE team=$1 AND id=$2 AND registry=$3",
    )
    .bind(team)
    .bind(uid)
    .bind(host)
    .fetch_one(&c.st.db)
    .await?;
    Ok(Some(serde_json::from_str(&pools::open(
        &c.st,
        &format!("registry:{team}:{host}:{uid}"),
        &secret,
    )?)?))
}

fn install(path: &std::path::Path, uid: &str, scope: &str) -> anyhow::Result<String> {
    // 不给导入任务创建公开别名；必须由已授权工作区的试跑事务绑定模板。
    let output = Command::new("timeout")
        .args(["-k", "10", "900"])
        .arg(std::env::current_exe()?)
        .args(["template-import", "--rootfs"])
        .arg(path)
        .arg(uid)
        .env("OPENSANDBOX_PRIVATE_BUILD", "1")
        .env("OPENSANDBOX_PRIVATE_SCOPE", scope)
        .output()?;
    anyhow::ensure!(output.status.success());
    let result: V = serde_json::from_slice(&output.stdout)?;
    Ok(result["image"]
        .as_str()
        .filter(|id| id.len() == 64)
        .ok_or_else(|| anyhow::anyhow!("image"))?
        .into())
}

fn permitted(rules: &V, spec: &V) -> Result<()> {
    if rules["enabled"] != true
        || (spec["registry"].is_string()
            && !rules["registries"]
                .as_array()
                .is_some_and(|v| v.contains(&spec["registry"])))
    {
        return Err(Fault::denied());
    }
    Ok(())
}

async fn execute(st: &Store, row: &sqlx::postgres::PgRow) -> anyhow::Result<()> {
    let uid: &str = row.get("id");
    let spec: V = row.get("spec");
    let state: V = row.get("state");
    let c = context(st, row).await?;
    let rules = policy::effective(st, &c.user.team).await?;
    permitted(&rules, &spec)?;
    let size = row.get::<Option<i64>, _>("upload_size").map(|v| v as u64);
    if let Some(n) = size {
        uploads::check_size(&rules, n)?;
    }
    let reserve = rules["minFreeGiB"].as_u64().unwrap() << 30;
    let limit = rules["expandedGiB"].as_u64().unwrap() << 30;
    let tmp = tempfile::tempdir_in(home().join(".cache"))?;
    // 归档和转换后的 OCI 文件同时存在，解包前按实测展开量再检查水位。
    anyhow::ensure!(crate::disk::space(tmp.path())?.1 >= reserve + size.unwrap_or(0) * 2);
    let dest = tmp.path().join("layout");
    let raw = spec["image"].as_str().unwrap().to_string();
    let pin = if spec["registry"].is_string() {
        let auth = credentials(&c, &spec).await?;
        let source = raw.clone();
        let (pin, auth) = tokio::task::spawn_blocking(move || {
            let pin = registry::resolve(
                &source,
                auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
            )?;
            Ok::<_, anyhow::Error>((pin, auth))
        })
        .await??;
        if state["publishedDigest"] == pin
            && state["templateID"].is_string()
            && state["error"].is_null()
            && state["seeded"] == true
        {
            sqlx::query("SELECT id FROM objects WHERE id=$1 AND team=$2 AND data->>'build'=$3 AND data->>'status'='ready'")
                .bind(state["templateID"].as_str()).bind(&c.user.team).bind(state["revision"].as_str()).fetch_one(&st.db).await?;
            progress(st, uid, "unchanged", json!({"sourceDigest":pin})).await?;
            return Ok(());
        }
        progress(st, uid, "pull", json!({"sourceDigest":pin})).await?;
        let path = dest.clone();
        let digest = pin.clone();
        tokio::task::spawn_blocking(move || {
            registry::pull(
                &raw,
                &digest,
                auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
                &path,
                reserve,
            )
        })
        .await??;
        pin
    } else {
        progress(st, uid, "archive", json!({})).await?;
        let src = tmp.path().join("image.tar");
        let pin = if let Some(n) = size {
            format!(
                "sha256:{}",
                artifact::get_upload(&uploads::key(uid), &src, n).await?
            )
        } else {
            let bytes: Vec<u8> =
                sqlx::query_scalar("SELECT archive FROM image_imports WHERE id=$1")
                    .bind(uid)
                    .fetch_one(&st.db)
                    .await?;
            tokio::fs::write(&src, &bytes).await?;
            format!("sha256:{}", digest(&bytes))
        };
        let path = dest.clone();
        tokio::task::spawn_blocking(move || {
            registry::archive(&src, &path)?;
            Ok::<_, anyhow::Error>(pin)
        })
        .await??
    };
    progress(st, uid, "scan", json!({"sourceDigest":pin})).await?;
    let path = dest.clone();
    let expanded =
        tokio::task::spawn_blocking(move || crate::oci::scan_import(&path, limit)).await??;
    let latest = policy::effective(st, &c.user.team).await?;
    permitted(&latest, &spec)?;
    anyhow::ensure!(expanded <= latest["expandedGiB"].as_u64().unwrap() << 30);
    anyhow::ensure!(
        crate::disk::space(tmp.path())?.1
            >= (latest["minFreeGiB"].as_u64().unwrap() << 30) + expanded * 2
    );
    progress(st, uid, "inject", json!({})).await?;
    let name = uid.to_string();
    let scope = crate::distribution::scope(&c.user.team);
    let image = tokio::task::spawn_blocking(move || install(&dest, &name, &scope)).await??;
    progress(st, uid, "distribute", json!({"imageDigest":image})).await?;
    if !super::image::remote() {
        // 同摘要可能已在公共域或其他工作区挂载，只认可当前工作区的签名视图。
        let private = format!("{}/{}", crate::distribution::scope(&c.user.team), image);
        let until = now() + 20.;
        while !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=$1 AND instance=$2 AND (health#>'{placement,privateImages}') ? $3)")
            .bind(&st.node).bind(&st.instance).bind(&private).fetch_one(&st.db).await?{
            anyhow::ensure!(now()<until);
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    let c = context(st, row).await?;
    credentials(&c, &spec).await?;
    progress(st, uid, "trial", json!({})).await?;
    let mut input = spec.clone();
    for key in [
        "registry",
        "image",
        "credentialID",
        "snapshot",
        "prewarm",
        "autoUpdate",
    ] {
        input.as_object_mut().unwrap().remove(key);
    }
    input["imageDigest"] = json!(image);
    if state["revision"].is_string() {
        input["_expectedImportBuild"] = state["revision"].clone()
    }
    let template = resources::build_body(&c, state["templateID"].as_str(), input).await?;
    if template["status"] != "ready"
        || template["lastError"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        if state["templateID"].is_null() {
            progress(
                st,
                uid,
                "trial",
                json!({"templateID":template["id"],"revision":template["build"]}),
            )
            .await?
        }
        anyhow::bail!("trial")
    }
    progress(st,uid,"initialize",json!({"templateID":template["id"],"revision":template["build"],"publishedDigest":pin,"seeded":false})).await?;
    let snapshot = seed::apply(&c, &template, &spec).await?;
    progress(
        st,
        uid,
        "published",
        json!({"snapshotID":snapshot,"seeded":true}),
    )
    .await?;
    Ok(())
}

// 节点池和仓库白名单都在领取时校验，多个 Worker 并行消费同一队列。
async fn next(st: &Store) -> anyhow::Result<bool> {
    let ts = now();
    sqlx::query("UPDATE image_imports SET state=state||'{\"status\":\"failed\",\"error\":\"timeout\"}'::jsonb WHERE (state->>'status'='building' AND started<$1) OR (state->>'status'='queued' AND COALESCE(started,created)<$2)")
        .bind(ts-1900.).bind(ts-86400.).execute(&st.db).await?;
    sqlx::query("UPDATE image_imports SET archive=NULL WHERE archive IS NOT NULL AND created<$1 AND state->>'status'='failed'").bind(ts-86400.).execute(&st.db).await?;
    // 到期跟踪只排入既有队列，避免自动更新在租户满额时额外占用构建槽位。
    if let Some((uid,team))=sqlx::query_as::<_,(String,String)>("SELECT id,team FROM image_imports WHERE next_check<$1 AND state->>'status'='ready' ORDER BY next_check LIMIT 1").bind(ts).fetch_optional(&st.db).await?{
        let rules=policy::effective(st,&team).await?;
        let mut tx=st.db.begin().await?;
        let row=sqlx::query("SELECT spec FROM image_imports WHERE id=$1 AND next_check<$2 FOR UPDATE SKIP LOCKED").bind(&uid).bind(ts).fetch_optional(&mut *tx).await?;
        if let Some(row)=row{
            sqlx::query("SELECT id FROM teams WHERE id=$1 FOR UPDATE").bind(&team).execute(&mut *tx).await?;
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM image_imports WHERE team=$1 AND state->>'status' IN ('queued','building','uploading')").bind(&team).fetch_one(&mut *tx).await?;
            if permitted(&rules,&row.get("spec")).is_ok() && count<rules["concurrency"].as_i64().unwrap(){
                sqlx::query(r#"UPDATE image_imports SET next_check=NULL,started=$2,state=state||'{"status":"queued","stage":"queued"}'::jsonb WHERE id=$1"#).bind(&uid).bind(ts).execute(&mut *tx).await?;
            }else{
                sqlx::query("UPDATE image_imports SET next_check=$2 WHERE id=$1").bind(&uid).bind(ts+60.).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
    }
    let Some(row)=sqlx::query(r#"WITH pending AS (
      SELECT j.id FROM image_imports j JOIN teams t ON t.id=j.team JOIN accounts a ON a.id=t.account
      JOIN nodes n ON n.id=$1 JOIN pools p ON p.id=n.pool
      WHERE j.state->>'status'='queued'
      AND (j.upload_size IS NULL OR $4)
      AND n.instance=$3 AND n.mode='ready' AND p.mode='ready' AND (p.accounts='[]'::jsonb OR p.accounts ? t.account)
      AND a.enabled AND NOT a.blocked AND t.enabled ORDER BY j.created LIMIT 1 FOR UPDATE OF j SKIP LOCKED)
      UPDATE image_imports j SET state=(state-'error')||'{"stage":"resolve","status":"building","logs":["queued","resolve"]}'::jsonb,
      started=$2,next_check=NULL FROM pending WHERE j.id=pending.id RETURNING j.id,j.team,j.actor,j.issuer,j.ip,j.epoch,j.state,j.spec,j.upload_size"#)
      .bind(&st.node).bind(ts).bind(&st.instance).bind(artifact::enabled()).fetch_optional(&st.db).await? else{return Ok(false)};
    let uid: &str = row.get("id");
    let ok = matches!(
        tokio::time::timeout(Duration::from_secs(1800), execute(st, &row)).await,
        Ok(Ok(()))
    );
    sqlx::query(r#"UPDATE image_imports SET state=state||CASE WHEN $3 THEN '{"status":"ready"}'::jsonb ELSE jsonb_build_object('status','failed','error',state->>'stage') END,
      next_check=CASE WHEN $3 AND state->>'autoUpdate'='true' THEN $4 END,archive=CASE WHEN $3 THEN NULL ELSE archive END
      WHERE id=$1 AND started=$2 AND state->>'status'='building'"#)
      .bind(uid).bind(ts).bind(ok).bind(now()+3600.).execute(&st.db).await?;
    Ok(true)
}
pub async fn consume(st: Store) {
    let mut cleanup = 0.;
    loop {
        if artifact::enabled() && now() > cleanup {
            cleanup = now() + 60.;
            if uploads::cleanup(&st).await.is_err() {
                eprintln!("导入暂存清理将在下轮重试");
            }
        }
        match next(&st).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => eprintln!("image import queue: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
