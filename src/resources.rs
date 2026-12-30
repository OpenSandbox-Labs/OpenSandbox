use crate::{
    catalog,
    gateway::Call,
    model::*,
    pools, quota,
    store::{Store, audit_tx},
};
use serde_json::{Value as V, json};

pub async fn list(c: &Call, kind: &str) -> Result<V> {
    let rows = c.st.items(&c.user.team, kind).await?;
    let mut records = vec![];
    for mut r in rows {
        if kind == "snapshot" {
            if c.user
                .visible(r["_cfg"]["exclusive"].as_str().unwrap_or_default())
            {
                records.push(crate::storage::snapshot_view(&c.user, r));
            }
            continue;
        }
        if kind == "template" && c.user.access == "viewer" {
            // 查看者仅需要模板目录作展示和事件筛选，构建脚本和就绪探针可能携带业务信息。
            records.push(
                json!({"id":r["id"],"name":r["name"],"status":r["status"],"title":r["title"]}),
            );
            continue;
        }
        if kind == "template" {
            r = crate::builds::describe(r, &c.user);
            r["instances"]=json!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM sessions WHERE team=$1 AND template=$2 AND state<>'deleted' AND doc->'cfg'->>'warm' IS NULL")
                .bind(&c.user.team).bind(r["id"].as_str()).fetch_one(&c.st.db).await?);
        }
        if kind == "volume" {
            let refs = crate::storage::volume_references(
                &mut *c.st.db.acquire().await?,
                &c.user.team,
                r["id"].as_str().unwrap(),
            )
            .await?;
            // 完整暂停释放独占权，但仍保留删除保护；两个计数分别用于挂载选择和引用展示。
            r["activeInstances"] = json!(refs.iter().filter(|x| x["active"] == true).count());
            r["instances"] = json!(refs.iter().filter(|x| x["kind"] == "sandbox").count());
            r["references"] = json!(refs);
        }
        records.push(public(r));
    }
    Ok(json!(records))
}
fn edition(b: &V) -> Result<&str> {
    match b["edition"].as_str().unwrap_or("flash") {
        x @ ("flash" | "container") => Ok(x),
        _ => Err(Fault::bad("版本无效")),
    }
}
pub async fn save_key(c: &Call, uid: Option<&str>, rotate: bool) -> Result<V> {
    save_key_body(c, uid, rotate, c.body()?, false).await
}
pub async fn debug_key(c: &Call, sid: &str) -> Result<V> {
    save_key_body(c, None, false, crate::key_scope::debug(c, sid)?, true).await
}
pub(crate) async fn save_key_body(
    c: &Call,
    uid: Option<&str>,
    rotate: bool,
    b: V,
    debug: bool,
) -> Result<V> {
    let u = &c.user;
    let st = &c.st;
    // 拼错作用域字段不能降级为兼容模式的完整权限。
    if b.as_object().unwrap().keys().any(|k| {
        !matches!(
            k.as_str(),
            "description"
                | "mode"
                | "cidrs"
                | "enabled"
                | "expiresAt"
                | "vpc"
                | "allowSecrets"
                | "edition"
                | "policy"
                | "mcpTools"
        )
    }) {
        return Err(Fault::bad("不支持的密钥参数"));
    }
    let mut tx = st.db.begin().await?;
    let result = key_tx(&mut tx, u, uid, rotate, b, debug, &c.rid).await?;
    tx.commit().await?;
    Ok(result)
}

// 初始化与日常签发共享额度、权限和审计逻辑。
pub(crate) async fn key_tx(
    tx: &mut crate::store::Tx<'_>,
    u: &User,
    uid: Option<&str>,
    rotate: bool,
    b: V,
    debug: bool,
    rid: &str,
) -> Result<V> {
    let mut key: V = if let Some(uid) = uid {
        sqlx::query_scalar(
            "SELECT data FROM objects WHERE team=$1 AND kind='key' AND id=$2 FOR UPDATE",
        )
        .bind(&u.team)
        .bind(uid)
        .fetch_one(&mut **tx)
        .await?
    } else {
        quota::resource(tx, &u.account, "key", 0).await?;
        json!({"id":id("key"),"enabled":true,"mode":"all","cidrs":[],"createdBy":u.actor,
            "description":"","edition":edition(&b)?,"debug":debug})
    };
    if key["debug"] == true && uid.is_some() && (rotate || b != json!({"enabled":false})) {
        return Err(Fault::denied());
    }
    let id = key["id"].as_str().unwrap().to_owned();
    let scope = |k: &V| {
        json!([
            k["enabled"],
            k["mode"],
            k["cidrs"],
            k["expiresAt"],
            k["vpc"].as_str().unwrap_or_default(),
            k["allowSecrets"] == true,
            k["mcpTools"],
            k["policy"]
        ])
    };
    let before = scope(&key);
    if b.get("description").is_some() {
        key["description"] = json!(label(&b, "description", 120)?)
    }
    // 工具专用密钥只能调整白名单，不能用空值将它升级成通用 E2B 密钥。
    if let Some(tools) = b.get("mcpTools") {
        key["mcpTools"] = json!(crate::mcp::scopes(tools)?);
    }
    if let Some(grant) = b["allowSecrets"].as_bool() {
        key["allowSecrets"] = json!(grant);
    }
    crate::key_scope::save(tx, u, &mut key, &b).await?;
    if let Some(enabled) = b["enabled"].as_bool() {
        key["enabled"] = json!(enabled)
    }
    if b.get("expiresAt").is_some() {
        if !b["expiresAt"].is_null() && b["expiresAt"].as_f64().unwrap_or_default() <= now() {
            return Err(Fault::bad("过期时间应晚于当前时间"));
        }
        key["expiresAt"] = b["expiresAt"].clone();
    }
    if let Some(mode) = b["mode"].as_str() {
        if !matches!(mode, "all" | "allow" | "deny") {
            return Err(Fault::bad("来源策略无效"));
        }
        let mut cidrs = vec![];
        if mode != "all" {
            let list = b["cidrs"]
                .as_array()
                .filter(|l| !l.is_empty() && l.len() <= 50)
                .ok_or_else(|| Fault::bad("请填写来源 IP 或 CIDR"))?;
            for ip in list {
                let raw = ip.as_str().unwrap_or("").trim();
                let net = if let Ok(addr) = raw.parse::<std::net::IpAddr>() {
                    ipnet::IpNet::from(addr)
                } else {
                    raw.parse::<ipnet::IpNet>()
                        .map_err(|_| Fault::bad("IP 或 CIDR 无效"))?
                };
                cidrs.push(net.to_string());
            }
        }
        key["mode"] = json!(mode);
        key["cidrs"] = json!(cidrs);
    }
    if let Some(vpc) = b["vpc"].as_str() {
        if !vpc.is_empty() && !safe_id(vpc) {
            return Err(Fault::bad("VPC 标识无效"));
        }
        key["vpc"] = json!(vpc);
    }
    // 收紧、停用后再放开也不复活旧连接，变更授权时令牌代次独立递增。
    if scope(&key) != before {
        key["_grant"] = json!(random(12));
    }
    let raw = if uid.is_none() || rotate {
        let value = format!("e2b_{}", random(30));
        key["masked"] = json!(format!(
            "{}••••••••{}",
            &value[..9],
            &value[value.len() - 5..]
        ));
        key["_digest"] = json!(digest(&value));
        Some(value)
    } else {
        None
    };
    if uid.is_none() {
        key = Store::add(tx, u, "key", &id, &id, key).await?;
    } else {
        key["updatedAt"] = json!(now());
        sqlx::query("UPDATE objects SET data=$1,updated=$2 WHERE team=$3 AND id=$4")
            .bind(&key)
            .bind(now())
            .bind(&u.team)
            .bind(&id)
            .execute(&mut **tx)
            .await?;
    }
    audit_tx(
        tx,
        u,
        if debug {
            "key.debug"
        } else if rotate {
            "key.rotate"
        } else if uid.is_none() {
            "key.create"
        } else {
            "key.update"
        },
        &id,
        "",
        rid,
    )
    .await?;

    let mut out = public(key);
    // 只有创建或轮换的这一次响应包含完整密钥，数据库只存随机密钥的摘要。
    if let Some(value) = raw {
        out["secret"] = json!(value);
    }
    Ok(out)
}
pub async fn secret(c: &Call) -> Result<V> {
    let b = c.body()?;
    let title = name(label(&b, "name", 48)?)?;
    let value = label(&b, "value", 2048)?;
    let uid = id("secret");
    let encrypted = pools::seal(&c.st, &uid, value)?;
    let mut tx = c.st.db.begin().await?;
    quota::account_lock(&mut tx, &c.user.account, true).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM objects WHERE account=$1 AND kind='secret'")
            .bind(&c.user.account)
            .fetch_one(&mut *tx)
            .await?;
    if count >= 100 {
        return Err(Fault::quota("secrets"));
    }
    let obj = Store::add(
        &mut tx,
        &c.user,
        "secret",
        &uid,
        title,
        // OAuth 客户端密文只能用于换取短期令牌，禁止作为普通 API Key 或环境变量注入。
        json!({"_cipher":hex::encode(encrypted),"_m2m":serde_json::from_str::<V>(value).is_ok_and(|v|v.get("tokenUrl").is_some() && v.get("clientSecret").is_some())}),
    )
    .await?;
    audit_tx(&mut tx, &c.user, "secret.create", &uid, title, &c.rid).await?;
    tx.commit().await?;
    Ok(public(obj))
}
pub async fn volume(c: &Call) -> Result<V> {
    let b = c.body()?;
    crate::hotmount::check_volume(&b)?;
    if ["readOnly", "shareable"]
        .iter()
        .any(|k| b.get(*k).is_some_and(|v| !v.is_boolean()))
    {
        return Err(Fault::bad("readOnly 和 shareable 必须为布尔值"));
    }
    let kind = b["type"].as_str().unwrap_or("local");
    let shared = kind == "shared";
    let pool = crate::placement::check(&c.st, &c.user, &b).await?;
    let title = name(label(&b, "name", 48)?)?;
    let size = int(&b["sizeMB"], 128, 16, 8192)?;
    let vol = id("vol");
    let mut tx = c.st.db.begin().await?;
    quota::resource(&mut tx, &c.user.account, "volume", size).await?;
    // 共享卷也保留一个管理节点处理扩容和删除，运行时只绑定资源池和实际可用的 JuiceFS。
    let (node,pool):(String,String)=sqlx::query_as("SELECT n.id,n.pool FROM nodes n JOIN pools p ON p.id=n.pool
        WHERE n.mode='ready' AND n.heartbeat>$1 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
        AND p.mode='ready' AND (p.accounts='[]'::jsonb OR p.accounts ? $2)
        AND p.checked>$1-105 AND (p.probe->>'connected')::boolean IS TRUE
        AND ($3::text IS NULL OR n.pool=$3) AND (NOT $4 OR n.health->'juicefs'='true'::jsonb)
        ORDER BY n.heartbeat DESC LIMIT 1 FOR SHARE OF n,p")
        .bind(now()-15.).bind(&c.user.account).bind(pool).bind(shared)
        .fetch_optional(&mut *tx).await?.ok_or_else(|| if shared {
            Fault::new(503, "capacity", "指定资源池没有可用的 JuiceFS 执行节点")
        } else { Fault::capacity() })?;
    let item = Store::add(
        &mut tx,
        &c.user,
        "volume",
        &vol,
        title,
        json!({"status":"ready","sizeMB":size,
        "node":node,"pool":pool,"type":kind,"shareable":b["shareable"]!=false,"createdBy":c.user.actor,
        "accessRevision":0,"mountBlocked":false,"readOnly":b["readOnly"]==true}),
    )
    .await?;
    audit_tx(&mut tx, &c.user, "volume.create", &vol, title, &c.rid).await?;
    tx.commit().await?;
    Ok(item)
}

// 卷内容、容量和引用保持不变。只允许工作区所有者在线切换新挂载和恢复的许可。
pub async fn volume_access(c: &Call, uid: &str) -> Result<V> {
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    let b = c.body()?;
    let blocked = b["mountBlocked"]
        .as_bool()
        .ok_or_else(|| Fault::bad("请选择挂载权限"))?;
    let revision = b["expectedRevision"]
        .as_u64()
        .ok_or_else(|| Fault::bad("缺少挂载权限版本"))?;
    let mut tx = c.st.db.begin().await?;
    // 与创建、唤醒、热挂载使用相同的卷行锁。先拿锁再看活跃引用，避免在两个副本间遗漏刚提交的持有者。
    let mut obj: V = sqlx::query_scalar(
        "SELECT data FROM objects WHERE team=$1 AND id=$2 AND kind='volume' FOR UPDATE",
    )
    .bind(&c.user.team)
    .bind(uid)
    .fetch_one(&mut *tx)
    .await?;
    if obj["status"] != "ready" || obj["accessRevision"].as_u64().unwrap_or(0) != revision {
        return Err(Fault::conflict("存储卷状态已变化，请刷新后重试"));
    }
    if (obj["mountBlocked"] == true) == blocked {
        return Ok(public(obj));
    }
    if blocked && crate::scheduler::volume_in_use(&mut tx, &c.user.team, "", uid).await? {
        return Err(Fault::new(
            409,
            "volume_in_use",
            "请先撤挂此卷或完整暂停所有使用中的实例",
        ));
    }
    obj["mountBlocked"] = json!(blocked);
    obj["accessRevision"] = json!(revision + 1);
    sqlx::query("UPDATE objects SET data=$3,updated=$4 WHERE team=$1 AND id=$2 AND kind='volume'")
        .bind(&c.user.team)
        .bind(uid)
        .bind(&obj)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    let action = if blocked {
        "volume.block"
    } else {
        "volume.unblock"
    };
    audit_tx(
        &mut tx,
        &c.user,
        action,
        uid,
        obj["name"].as_str().unwrap_or_default(),
        &c.rid,
    )
    .await?;
    tx.commit().await?;
    Ok(public(obj))
}

pub async fn delete(c: &Call, kind: &str, key: &str) -> Result<V> {
    let item = c.st.item(&c.user.team, kind, key).await?;
    if kind == "snapshot" {
        c.user
            .check_env(&serde_json::from_value(item["_cfg"].clone())?)?;
    }
    let uid = item["id"].as_str().unwrap();
    if matches!(kind, "snapshot" | "volume") {
        c.job(uid, &format!("delete_{kind}"), V::Null)
            .on_node(&c.st, item["node"].as_str().unwrap())
            .await?;
    } else {
        let result = sqlx::query(
            "DELETE FROM objects WHERE team=$1 AND kind=$2 AND id=$3
            AND (kind<>'template' OR data->>'status'<>'building')",
        )
        .bind(&c.user.team)
        .bind(kind)
        .bind(uid)
        .execute(&c.st.db)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Fault::conflict("资源已经删除或模板正在构建"));
        }
    }
    if kind == "template" {
        crate::prewarm::reclaim(&c.st, Some(uid), None).await?;
    }
    c.st.audit(&c.user, &format!("{kind}.delete"), uid, "", &c.rid)
        .await?;
    Ok(json!({}))
}
pub async fn build(c: &Call, key: Option<&str>) -> Result<V> {
    build_body(c, key, c.body()?).await
}
// 两种管理入口共用构建事务和工作区额度。
pub async fn build_body(c: &Call, key: Option<&str>, b: V) -> Result<V> {
    if b.get("autoscaling").is_some() {
        return Err(Fault::bad("自动伸缩仅支持新建独立沙箱"));
    }
    let mut tx = c.st.db.begin().await?;
    let prior: V = if let Some(uid) = key {
        let v: V = sqlx::query_scalar(
            "SELECT data FROM objects WHERE team=$1 AND kind='template' AND id=$2 FOR UPDATE",
        )
        .bind(&c.user.team)
        .bind(uid)
        .fetch_one(&mut *tx)
        .await?;
        if let Some(expected) = b.get("_expectedImportBuild")
            && &v["build"] != expected
        {
            return Err(Fault::conflict("模板版本已切换，请重新导入"));
        }
        if v["status"] == "building" {
            return Err(Fault::conflict("模板正在构建"));
        }
        v
    } else {
        quota::resource(&mut tx, &c.user.account, "template", 0).await?;
        let source = b["base"].as_str().unwrap_or("base");
        catalog::builtin(&c.st, &c.user, source, None)
            .await?
            .ok_or_else(|| Fault::bad("基础模板不存在"))?
    };
    let name = name(if b.get("name").is_some() {
        label(&b, "name", 48)?
    } else {
        label(&prior, "name", 48)?
    })?;
    if catalog::builtins().iter().any(|r| r["id"] == name) {
        return Err(Fault::conflict("不能覆盖内置模板"));
    }
    let conflict:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM objects WHERE team=$1 AND kind='snapshot' AND split_part(name,':',1)=$2)")
        .bind(&c.user.team).bind(name).fetch_one(&mut *tx).await?;
    if conflict {
        return Err(Fault::conflict("模板与快照同名"));
    }
    let shape = Shape::default().patch(&prior)?.patch(&b)?;
    let uid = key.map(String::from).unwrap_or_else(|| id("tpl"));
    let build = id("rev");
    let mut fields = shape.value();
    for k in [
        "description",
        "initCommand",
        "periodicCommand",
        "intervalSeconds",
        "startCommand",
        "readyCommand",
        "image",
        "network",
    ] {
        fields[k] = b.get(k).unwrap_or(&prior[k]).clone();
    }
    // 原始步骤和初始化命令随同一个版本发布。控制台改写命令后不再展示旧步骤。
    if b.get("initCommand").is_some() {
        fields["_steps"] = if c.path.starts_with("/pop/") {
            b["_steps"].clone()
        } else {
            V::Null
        };
    }
    catalog::validate_template(&fields)?;
    let hooks = crate::builds::Hooks::parse(&fields)?;
    if fields["description"]
        .as_str()
        .is_some_and(|s| s.len() > 400)
    {
        return Err(Fault::bad("说明不能超过 400 个字符"));
    }
    let env = if let Some(v) = b.get("envVars") {
        catalog::seal_env(&c.st, &c.user.team, v)?
    } else {
        catalog::stored(&prior["_env"])?
    };
    // 接管旧版本可能让新脚本在实例启动时读取先前密文，因此替换或清空也需要密文授权。
    if !c.user.secret_access()
        && (!env.is_empty() || prior["_env"].as_object().is_some_and(|v| !v.is_empty()))
    {
        return Err(Fault::denied());
    }
    let mounts = if let Some(raw) = b.get("volumeMounts") {
        catalog::mounts(&c.st, &c.user, raw).await?
    } else {
        catalog::bound_mounts(&c.st, &c.user, &prior["volumeMounts"]).await?
    };
    let digest = b.get("artifactDigest").unwrap_or(&prior["artifactDigest"]);
    let artifact = crate::oci::lookup(&mut tx, &c.user.team, digest).await?;
    fields["artifactDigest"] = digest.clone();
    fields["artifact"] = json!(artifact);
    let pinned = match b.get("imageDigest") {
        // 改启动参数、名称或应用制品时继续试跑原有签名根，避免私有模板被换成节点当前基镜像。
        None => prior["_image"].as_str().unwrap_or_default(),
        Some(V::Null) => "",
        Some(d) => {
            let image = d
                .as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                .ok_or_else(|| Fault::bad("镜像摘要格式无效"))?;
            let trusted: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM nodes n JOIN pools p ON p.id=n.pool
                WHERE (n.image=$1 OR (n.health->'placement'->'imports') ? $1) AND (p.accounts='[]'::jsonb OR p.accounts ? $2))
                OR EXISTS(SELECT 1 FROM template_jobs WHERE team=$3 AND image=$1 AND status='ready')
                OR EXISTS(SELECT 1 FROM image_imports WHERE team=$3 AND state->>'imageDigest'=$1 AND state->>'status' IN ('building','ready'))",
            )
            .bind(image)
            .bind(&c.user.account)
            .bind(&c.user.team)
            .fetch_one(&mut *tx)
            .await?;
            if !trusted && prior["_image"] != image {
                return Err(Fault::bad("仅支持已授权节点发布的受信镜像摘要"));
            }
            image
        }
    };
    let mount_data: Vec<_> = mounts
        .iter()
        .map(|m| json!({"name":m.id,"path":m.path,"readOnly":m.read_only,"subPath":m.sub_path}))
        .collect();
    crate::builds::lock_volumes(&mut tx, &c.user.team, &json!(mount_data)).await?;
    let history = prior["history"].as_array().cloned().unwrap_or_default();
    fields = merge(
        fields,
        json!({"name":name,"_env":env,"build":build,"history":history,"status":"building",
        "volumeMounts":mount_data,"edition":if key.is_some(){edition(&prior)?}else{edition(&b)?},
        "createdBy":c.user.actor,"base":if key.is_some(){&prior["base"]}else{&prior["id"]}}),
    );
    if key.is_some() {
        fields["_priorName"] = prior["name"].clone();
    }
    if key.is_some() && prior["status"] == "ready" {
        fields["_fallback"] = prior.clone();
    }
    let pending = if key.is_some() {
        fields["updatedAt"] = json!(now());
        // 试跑期间保留已发布的名称和引用，改名与切换构建版本一起提交。
        sqlx::query_scalar::<_, V>(
            "UPDATE objects SET data=data || $2::jsonb,updated=$3 WHERE id=$1 RETURNING data",
        )
        .bind(&uid)
        .bind(fields)
        .bind(now())
        .fetch_one(&mut *tx)
        .await?
    } else {
        Store::add(&mut tx, &c.user, "template", &uid, name, fields).await?
    };
    audit_tx(&mut tx, &c.user, "template.build", &uid, &build, &c.rid).await?;
    tx.commit().await?;
    // 使用独立、受相同额度和安全策略限制的实例执行启动命令及就绪探针。
    let ts = now();
    let mut cfg = catalog::resolve(
        &c.st,
        &c.user,
        &json!({"templateID":"base","timeout":60,"autoPause":false}),
    )
    .await?;
    cfg.template = uid.clone();
    cfg.title = name.into();
    cfg.build = build.clone();
    cfg.shape = shape;
    // 试跑只验证空白镜像和启动行为。客户卷、环境密文均在正式实例上按授权注入。
    cfg.trial = true;
    cfg.hooks = hooks;
    cfg.image = pinned.into();
    cfg.artifact = artifact;
    cfg.edition = edition(&pending)?.into();
    cfg.start = pending["startCommand"].as_str().unwrap_or("").into();
    cfg.ready = pending["readyCommand"].as_str().unwrap_or("").into();
    let trial = catalog::launch(&c.st, &c.user, cfg, None, &pending, &c.rid).await;
    let checked = async {
        let info = trial?;
        let sid = info["sandboxID"].as_str().unwrap();
        // 清理失败同样走发布失败分支，不能绕开回退逻辑。
        c.job(sid, "delete", V::Null).route(&c.st).await?;
        Ok(info["imageDigest"].as_str().unwrap().to_owned())
    }
    .await;
    publish(&c.st, &pending, ts, checked).await
}

// 构建号充当所有权凭证。超时重试与旧 API 的迟到结果只有一个能发布，保留最近一个可用版本。
async fn publish(st: &Store, pending: &V, ts: f64, checked: Result<String>) -> Result<V> {
    let mut tx = st.db.begin().await?;
    let mut checked = checked;
    if checked.is_ok()
        && pending["_priorName"].is_string()
        && pending["_priorName"] != pending["name"]
    {
        // 与同账号下新建模板、命名快照共用锁，避免试跑期间有人占用了目标名。
        sqlx::query("SELECT a.id FROM accounts a JOIN teams t ON t.account=a.id WHERE t.id=$1 FOR UPDATE OF a")
            .bind(pending["team"].as_str()).execute(&mut *tx).await?;
        let conflict:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM objects
            WHERE team=$1 AND id<>$2 AND kind IN ('template','snapshot') AND split_part(name,':',1)=$3)")
            .bind(pending["team"].as_str()).bind(pending["id"].as_str()).bind(pending["name"].as_str()).fetch_one(&mut *tx).await?;
        if conflict {
            checked = Err(Fault::conflict("模板或快照名称已存在"))
        }
    }
    // 试跑不挂载客户卷。发布时再次锁定引用，避免试跑期间被撤回的权限进入新版本。
    if checked.is_ok()
        && let Err(error) = crate::builds::lock_volumes(
            &mut tx,
            pending["team"].as_str().unwrap(),
            &pending["volumeMounts"],
        )
        .await
    {
        checked = Err(error);
    }
    // 试跑过程中若管理员撤回授权，不能再将它发布为当前可用版本。
    if checked.is_ok()
        && let Err(error) = crate::oci::lookup(
            &mut tx,
            pending["team"].as_str().unwrap(),
            &pending["artifactDigest"],
        )
        .await
    {
        checked = Err(error);
    }
    let (status, message, image) = match checked {
        Ok(image) => ("ready", "镜像、启动命令及就绪检查通过".to_owned(), image),
        Err(e) => ("failed", e.message, String::new()),
    };
    let mut history = pending["history"].as_array().cloned().unwrap_or_default();
    history.insert(0,json!({"id":pending["build"],"createdAt":ts,"ms":((now()-ts)*1000.) as i64,"status":status,"message":message}));
    history.truncate(20);
    let updated = now();
    let mut result = if status == "failed" && pending["_fallback"]["status"] == "ready" {
        pending["_fallback"].clone()
    } else {
        merge(pending.clone(), json!({"status":status,"_image":image}))
    };
    if status == "ready" {
        // 新版本不能沿用旧版预热规则，已领取实例仍使用领取时固定的版本。
        // 发布授权和灰度只属于已确认的版本，新构建默认私有。
        for key in ["prewarm", "_recipe", "canary"] {
            result.as_object_mut().unwrap().remove(key);
        }
        crate::builds::runtime(&mut result);
    }
    if status == "failed" && pending["_priorName"].is_string() {
        result["name"] = pending["_priorName"].clone();
    }
    result.as_object_mut().unwrap().remove("_priorName");
    result.as_object_mut().unwrap().remove("_fallback");
    result["history"] = json!(history);
    result["updatedAt"] = json!(updated);
    result["lastError"] = json!(if status == "failed" {
        message.as_str()
    } else {
        ""
    });
    let item: Option<V> = sqlx::query_scalar(
        "UPDATE objects SET data=$4,name=$4::jsonb->>'name',updated=$5 WHERE team=$1 AND kind='template'
        AND id=$2 AND data->>'build'=$3 AND data->>'status'='building' RETURNING data",
    )
    .bind(pending["team"].as_str())
    .bind(pending["id"].as_str())
    .bind(pending["build"].as_str())
    .bind(result)
    .bind(updated)
    .fetch_optional(&mut *tx)
    .await?;
    let item = item.ok_or_else(|| Fault::conflict("本次构建已结束，请刷新"))?;
    // 指针、前一版兼容归档和本次产物同事务发布，读者不会拿到半发布的版本。
    crate::builds::archive(&mut tx, &pending["_fallback"]).await?;
    crate::builds::archive(&mut tx, &item).await?;
    tx.commit().await?;
    if status == "ready" && pending["prewarm"].is_object() {
        crate::prewarm::reclaim(st, pending["id"].as_str(), None).await?;
    }
    let mut out = item;
    out["imageDigest"] = out["_image"].clone();
    Ok(public(out))
}
pub async fn reap(st: &Store) -> Result<()> {
    let interrupted: Vec<(V, f64)> = sqlx::query_as(
        "SELECT data,updated FROM objects WHERE kind='template'
        AND data->>'status'='building' AND updated<$1 ORDER BY updated LIMIT 32",
    )
    .bind(now() - 300.)
    .fetch_all(&st.db)
    .await?;
    for (pending, start) in interrupted {
        let _ = publish(
            st,
            &pending,
            start,
            Err(Fault::worker("构建中断，请检查执行节点后重试")),
        )
        .await;
    }
    Ok(())
}
