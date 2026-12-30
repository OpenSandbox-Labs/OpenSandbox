use crate::{
    model::*,
    scheduler::{self, Created},
    store::Store,
    worker::Job,
};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;

pub fn builtins() -> Vec<V> {
    [
        ("base","Base Runtime","Base","Bash、BusyBox 和 Python 标准库","",""),
        ("code-interpreter-v1","Code Interpreter","Code","Python 与 JavaScript 持久上下文","",""),
        ("python","Python 3.12","Code","运行 Python 脚本和标准库工具","","python3 --version"),
        ("java","Java 21","Code","使用 OpenJDK 编译和运行 Java 程序","","javac -version"),
        ("go","Go 1.22","Code","编译和运行 Go 程序","","go version"),
        ("node","Node.js 22","Code","运行 Node.js 程序和工具","","node --version"),
        ("web","Web Server","Web","静态站点与 8000 端口预览",
         "printf '<h1>OpenSandbox</h1>' >index.html; exec /bin/busybox httpd -f -p 127.0.0.1:8000",
         "wget -qO- http://127.0.0.1:8000/"),
        ("workspace","开发工作区","SWE","Bash、Node.js 和文件工具","mkdir -p project","test -d project"),
        ("all-in-one","All-in-One","All-in-One","代码执行、文件操作和本地预览",
            "mkdir -p public; echo 'Ready' > public/index.html; exec /bin/busybox httpd -f -p 127.0.0.1:8000 -h public",
            "wget -qO- http://127.0.0.1:8000/"),
    ].into_iter().map(|(key,title,group,description,start,ready)|merge(
        if matches!(key,"java"|"go") { json!({"cpuCount":1,"memoryMB":768,"diskSizeMB":256}) } else { Shape::default().value() },
        json!({"id":key,"name":key,"title":title,"group":group,"description":description,
            "builtIn":true,"status":"ready","image":"opensandbox:python-node","startCommand":start,
            "readyCommand":ready,"volumeMounts":[],"network":{"allowPublicTraffic":false,"allowedPorts":if matches!(key,"web"|"all-in-one"){vec![8000]}else{vec![]}}}))).chain([crate::browser::template(),crate::desktop::template()]).collect()
}

fn optional(id: &str) -> bool {
    matches!(id, "java" | "go" | "browser" | "desktop")
}

// API 不持有镜像。只从账号获准使用的在线节点选择已安装工具的确切版本，轻量节点不会误报。
async fn installed(st: &Store, u: &User, pool: Option<&str>) -> Result<BTreeMap<String, String>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (tool) tool,
            CASE WHEN tool='desktop' THEN n.health->>'desktopImage' ELSE n.image END
        FROM nodes n JOIN pools p ON n.pool=p.id
        CROSS JOIN LATERAL (
            SELECT jsonb_array_elements_text(n.health#>'{placement,tools}') AS tool
            UNION ALL SELECT 'desktop' WHERE n.health->>'desktopImage' ~ '^[a-f0-9]{64}$'
        ) tools
        WHERE n.heartbeat>$1 AND n.heartbeat>=extract(epoch FROM pg_postmaster_start_time())
        AND n.mode='ready' AND p.mode='ready' AND (p.accounts='[]'::jsonb OR p.accounts ? $2)
        AND n.health#>>'{placement,ready}'='true' AND ($3::text IS NULL OR p.id=$3)
        ORDER BY tool,n.id",
    )
    .bind(now() - 15.)
    .bind(&u.account)
    .bind(pool)
    .fetch_all(&st.db)
    .await?;
    Ok(rows.into_iter().collect())
}

pub async fn market(st: &Store, u: &User) -> Result<Vec<V>> {
    let images = installed(st, u, None).await?;
    let mut entries = builtins();
    entries.retain(|t| {
        let id = t["id"].as_str().unwrap();
        !optional(id) || images.contains_key(id)
    });
    Ok(entries)
}

pub async fn builtin(st: &Store, u: &User, id: &str, pool: Option<&str>) -> Result<Option<V>> {
    let mut entry = builtins().into_iter().find(|t| t["id"] == id);
    if optional(id)
        && let Some(t) = &mut entry
    {
        let image = installed(st, u, pool)
            .await?
            .remove(id)
            .ok_or_else(|| Fault::conflict("当前资源池未安装此模板所需的工具"))?;
        t["_image"] = json!(image);
    }
    Ok(entry)
}

pub fn envs(v: &V) -> Result<BTreeMap<String, String>> {
    let env: BTreeMap<String, String> = if v.is_null() {
        BTreeMap::new()
    } else {
        serde_json::from_value(v.clone())?
    };
    if env.len() > 32 {
        return Err(Fault::bad("环境变量最多 32 个"));
    }
    for (k, v) in &env {
        if k.len() > 64
            || !k.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || v.len() > 2048
            || v.contains('\0')
            || ["OPENSANDBOX_", "LD_", "PYTHON", "FC_", "GCONV_"]
                .iter()
                .any(|prefix| k.starts_with(prefix))
            || matches!(
                &**k,
                "HOME" | "PATH" | "BASH_ENV" | "ENVD_DEFAULT_USER" | "ENVD_DEFAULT_WORKDIR"
            )
        {
            return Err(Fault::bad("环境变量名、值或保留字段无效"));
        }
    }
    Ok(env)
}
// 用户输入只在入口密封。模板、调度请求、会话和快照沿用同一份密文，不能把客户端输入解释成密文引用。
pub fn seal_env(st: &Store, team: &str, v: &V) -> Result<BTreeMap<String, String>> {
    envs(v)?
        .into_iter()
        .map(|(k, value)| {
            let uid = format!("env-{team}-{k}");
            let cipher = hex::encode(crate::pools::seal(st, &uid, &value)?);
            Ok((k, format!("{uid}:{cipher}")))
        })
        .collect()
}
pub fn stored(v: &V) -> Result<BTreeMap<String, String>> {
    if v.is_null() {
        Ok(BTreeMap::new())
    } else {
        Ok(serde_json::from_value(v.clone())?)
    }
}
pub fn open_env(st: &Store, cfg: &Config) -> Result<BTreeMap<String, String>> {
    cfg.env
        .iter()
        .map(|(k, raw)| {
            let (uid, data) = raw
                .split_once(':')
                .ok_or_else(|| Fault::worker("环境变量密文无效"))?;
            let bytes = hex::decode(data).map_err(|_| Fault::busy())?;
            Ok((k.clone(), crate::pools::open(st, uid, &bytes)?))
        })
        .collect()
}
// 快照里的是原始卷引用。每次重新开放客体访问前，必须读取当前许可。
pub(crate) fn check_mount_access(volume: &V) -> Result<()> {
    if volume["mountBlocked"] == true {
        return Err(Fault::new(
            403,
            "volume_access_revoked",
            "存储卷已停用挂载，请联系工作区所有者",
        ));
    }
    Ok(())
}

pub async fn mounts(st: &Store, u: &User, raw: &V) -> Result<Vec<Mount>> {
    resolve_mounts(st, u, raw, false).await
}

pub(crate) async fn resolve_mounts(st: &Store, u: &User, raw: &V, hot: bool) -> Result<Vec<Mount>> {
    let (mounts, workspace) = mount_specs(st, u, raw, hot).await?;
    if workspace.is_some() {
        return Err(Fault::bad("工作目录卷只能在新建实例时指定"));
    }
    Ok(mounts)
}

// 创建与运行中追加使用相同的卷归属、子路径和只读策略，目标路径分开，避免相互遮盖。
async fn mount_specs(
    st: &Store,
    u: &User,
    raw: &V,
    hot: bool,
) -> Result<(Vec<Mount>, Option<i64>)> {
    if raw.is_null() {
        return Ok((vec![], None));
    }
    let list = raw
        .as_array()
        .filter(|l| l.len() <= 5)
        .ok_or_else(|| Fault::bad("挂载数量不能超过 5"))?;
    let mut items: Vec<Mount> = vec![];
    let mut workspace = None;
    for m in list {
        let v = st.item(&u.team, "volume", label(m, "name", 80)?).await?;
        check_mount_access(&v)?;
        let path = label(m, "path", 80)?;
        if hot && !path.strip_prefix("/mnt/live/").is_some_and(safe_id) {
            return Err(Fault::bad("追加路径应为 /mnt/live/单级目录"));
        }
        if !hot
            && path != "/home/user"
            && (path == "/mnt/live" || !path.strip_prefix("/mnt/").is_some_and(safe_id))
        {
            return Err(Fault::bad("挂载路径应为 /mnt/卷目录"));
        }
        let id = v["id"].as_str().unwrap();
        if items.iter().any(|a| a.path == path || a.id == id) {
            return Err(Fault::bad("路径或存储卷重复"));
        }
        let sub_path = match m.get("subPath") {
            None => "",
            Some(v) => v.as_str().ok_or_else(|| Fault::bad("子路径必须为字符串"))?,
        };
        if sub_path.len() > 240
            || (!sub_path.is_empty()
                && sub_path.split('/').any(|part| {
                    matches!(part, "" | "." | "..") || part.chars().any(char::is_control)
                }))
        {
            return Err(Fault::bad("挂载子路径需是卷内相对目录"));
        }
        if m.get("readOnly").is_some_and(|v| !v.is_boolean()) {
            return Err(Fault::bad("只读标志必须为布尔值"));
        }
        let read_only = v["readOnly"] == true || m["readOnly"] == true;
        // 工作目录承载运行时写入，不能被只读卷、子目录或另一份工作盘遮盖。
        if path == "/home/user" {
            if read_only || !sub_path.is_empty() {
                return Err(Fault::bad("工作目录只能挂载完整的可写卷"));
            }
            workspace = Some(v["sizeMB"].as_i64().ok_or_else(Fault::absent)?);
        }
        items.push(Mount {
            id: id.into(),
            path: path.into(),
            sub_path: sub_path.into(),
            read_only,
            shared: v["type"] == "shared",
            shareable: v["shareable"] != false,
        });
    }
    Ok((items, workspace))
}
// 版本配置保存的是卷 ID。卷删除后即使有人用该 ID 作为新卷名称，也不能悄悄换源。
pub async fn bound_mounts(st: &Store, u: &User, raw: &V) -> Result<Vec<Mount>> {
    let result = mounts(st, u, raw).await?;
    for (i, m) in result.iter().enumerate() {
        if raw[i]["name"] != m.id {
            return Err(Fault::conflict("模板绑定的原始存储卷已不可用"));
        }
    }
    Ok(result)
}

pub fn network(v: &V) -> Result<V> {
    if v["allowPublicTraffic"] == true || v["maskRequestHost"].as_str().is_some() {
        return Err(Fault::bad("隔离节点仅允许沙箱内回环和授权端口预览"));
    }
    let mut ports: Vec<u16> = match v.get("allowedPorts") {
        None => vec![],
        Some(p) => serde_json::from_value(p.clone())
            .map_err(|_| Fault::bad("端口应为 1 到 65535 的整数"))?,
    };
    if ports.len() > 32 || ports.contains(&0) || ports.contains(&18761) || ports.contains(&18762) {
        return Err(Fault::bad("最多开放 32 个非零端口"));
    }
    ports.sort_unstable();
    ports.dedup();
    Ok(
        json!({"allowPublicTraffic":false,"allowOut":[],"denyOut":["0.0.0.0/0","::/0"],"allowedPorts":ports}),
    )
}
pub fn validate_template(t: &V) -> Result<()> {
    for k in [
        "initCommand",
        "startCommand",
        "readyCommand",
        "periodicCommand",
    ] {
        if !t[k].is_null() && !t[k].is_string() {
            return Err(Fault::bad("模板命令应为字符串"));
        }
        if let Some(s) = t[k].as_str()
            && (s.len() > 4096 || s.contains('\0'))
        {
            return Err(Fault::bad("模板命令长度上限为 4096 字节"));
        }
    }
    if t["image"] != "opensandbox:python-node" {
        return Err(Fault::bad("只能使用当前节点已导入且通过校验的镜像"));
    }
    if t["network"].get("rules").is_some() {
        return Err(Fault::bad("请在创建实例时设置凭证"));
    }
    network(&t["network"])?;
    Ok(())
}

pub fn metadata(value: &V) -> Result<BTreeMap<String, String>> {
    let meta = if value.is_null() {
        BTreeMap::new()
    } else {
        serde_json::from_value::<BTreeMap<String, String>>(value.clone())?
    };
    if meta.len() > 16
        || meta
            .iter()
            .any(|(k, v)| k.is_empty() || k.len() > 120 || v.len() > 512)
    {
        return Err(Fault::bad("元数据超出上限"));
    }
    Ok(meta)
}

pub(crate) fn check_workspace(cfg: &Config, disk: i64) -> Result<()> {
    if cfg.mounts.iter().any(|m| m.path == "/home/user") {
        if cfg.keep_workspace {
            return Err(Fault::bad("已有工作目录卷，不能同时指定 keepWorkspace"));
        }
        if disk != cfg.shape.disk {
            return Err(Fault::conflict("实例变配不能改变已有工作目录卷的容量"));
        }
    }
    if cfg.keep_workspace {
        // 删除时工作盘会变成团队可见的命名卷，不能放宽私享权限或保留内部任务数据。
        if !cfg.exclusive.is_empty() || cfg.warm.is_some() || cfg.trial {
            return Err(Fault::bad("私享、预热和试跑实例不能保留工作目录"));
        }
        if disk > 8192 {
            return Err(Fault::bad("保留工作目录的容量上限为 8192 MiB"));
        }
    }
    Ok(())
}

pub async fn resolve(st: &Store, u: &User, b: &V) -> Result<Config> {
    crate::hotmount::check_create(b)?;
    let profile = crate::placement::profile();
    let map = b
        .as_object()
        .ok_or_else(|| Fault::bad("请提交 JSON 对象"))?;
    for k in map.keys() {
        if !matches!(
            k.as_str(),
            "templateID"
                | "templateVersion"
                | "visibility"
                | "expectedArtifactDigest"
                | "timeout"
                | "metadata"
                | "autoPause"
                | "autoPauseMemory"
                | "autoResume"
                | "idleSeconds"
                | "lightSleepAfterSeconds"
                | "maxLifetimeSeconds"
                | "renewOnActivitySeconds"
                | "protectBackground"
                | "pausedRetentionSeconds"
                | "allow_internet_access"
                | "allowInternetAccess"
                | "secure"
                | "network"
                | "secrets"
                | "envVars"
                | "volumeMounts"
                | "keepWorkspace"
                | "autoscaling"
                | "cpuCount"
                | "memoryMB"
                | "diskSizeMB"
                | "edition"
                | "poolID"
                | "concurrency"
        ) && profile.get(k).is_none()
        {
            return Err(Fault::bad(format!("不支持的创建参数 {k}")));
        }
    }
    if b["autoPauseMemory"] == false {
        return Err(Fault::bad("自动暂停仅支持完整快照，只盘暂停需手动请求"));
    }
    if b.get("keepWorkspace").is_some_and(|v| !v.is_boolean()) {
        return Err(Fault::bad("keepWorkspace 必须为布尔值"));
    }
    let timeout = int(&b["timeout"], 300, 1, 604800)? as u64;
    let template = b["templateID"]
        .as_str()
        .unwrap_or("base")
        .trim_end_matches(":latest");
    let edition = b["edition"].as_str().unwrap_or("flash");
    if !matches!(edition, "flash" | "container") {
        return Err(Fault::bad("版本无效"));
    }
    let meta = metadata(&b["metadata"])?;
    let pool = crate::placement::check(st, u, b).await?;
    let mut config = Config {
        trial: false,
        warm: None,
        artifact: None,
        hooks: Default::default(),
        browser: false,
        desktop: false,
        shape: Shape::default(),
        autoscaling: None,
        template: template.into(),
        title: template.into(),
        edition: edition.into(),
        image: String::new(),
        timeout,
        max_life: int(&b["maxLifetimeSeconds"], 0, 0, 2592000)? as u64,
        renew_after_call: int(&b["renewOnActivitySeconds"], 0, 0, 604800)? as u64,
        idle: 60,
        light_idle: 0,
        retention: int(&b["pausedRetentionSeconds"], 86400, 1, 604800)? as u64,
        auto_pause: b["autoPause"] != false,
        protect_background: b["protectBackground"] != false,
        auto_wake: b["autoResume"]["enabled"] != false && b["autoResume"] != false,
        meta,
        env: BTreeMap::new(),
        env_owner: String::new(),
        exclusive: match b.get("visibility") {
            None => String::new(),
            Some(v) if v == "workspace" => String::new(),
            Some(v) if v == "private" => u.subject(),
            _ => return Err(Fault::bad("visibility 必须为 private 或 workspace")),
        },
        mounts: Vec::new(),
        keep_workspace: b["keepWorkspace"] == true,
        start: String::new(),
        ready: String::new(),
        source: None,
        network: crate::outbound::configure(
            if u.secret_access() {
                b["metadata"]["fc.sandbox.identity.name"].as_str()
            } else {
                None
            },
            st,
            &u.team,
            &V::Null,
            b,
            true,
        )
        .await?,
        build: String::new(),
        pool,
    };
    let builtin = builtin(st, u, template, config.pool.as_deref()).await?;
    config.browser = builtin.is_some() && template == "browser";
    let t = if let Some(t) = builtin {
        crate::builds::select(st, t, &b["templateVersion"]).await?
    } else {
        // E2B 客户端可直接传模板名:别名。优先精确匹配既有快照标签，保持旧调用语义。
        let tagged = template.split_once(':');
        let row:V=sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND ((kind='template' AND (id=$2 OR name=$2 OR id=$3 OR name=$3))
            OR (kind='snapshot' AND (id=$2 OR name=$2 OR name=$2||':default'))) ORDER BY (id=$2) DESC,(name=$2) DESC,(id=$3) DESC LIMIT 1")
            .bind(&u.team).bind(template).bind(tagged.map(|p|p.0)).fetch_optional(&st.db).await?.ok_or_else(||Fault::bad("模板或快照不存在"))?;
        let mut requested = b["templateVersion"].clone();
        if let Some((_, tag)) = tagged
            && row["kind"] == "template"
        {
            if !requested.is_null() && requested != tag {
                return Err(Fault::bad("模板标签与指定版本不一致"));
            }
            requested = json!(tag);
        }
        let row = crate::builds::select(st, row, &requested).await?;
        if row["kind"] == "snapshot" {
            if row["expiresAt"].as_f64().unwrap_or(0.) <= now() {
                return Err(Fault::conflict("快照已过期"));
            }
            if !envs(&b["envVars"])?.is_empty()
                || b.get("secrets").is_some()
                || b["volumeMounts"].as_array().is_some_and(|a| !a.is_empty())
            {
                return Err(Fault::bad("快照恢复不能覆盖挂载和环境"));
            }
            let mut origin: Config = serde_json::from_value(row["_cfg"].clone())?;
            // 从快照派生的沙箱不继承源实例的出网凭据和放行策略。
            origin.network = config.network.clone();
            u.check_env(&origin)?;
            // 新分支单独选择是否保留工作盘，不继承源实例的保留意愿。
            origin.keep_workspace = config.keep_workspace;
            // 克隆和恢复只继承分支点实际规格，不复制原实例的伸缩授权与预留。
            if b.get("autoscaling").is_some() {
                return Err(Fault::bad("快照恢复不支持指定自动伸缩策略"));
            }
            origin.autoscaling = None;
            if !origin.exclusive.is_empty() && b["visibility"] == "workspace" {
                return Err(Fault::bad("私享快照只能恢复为私享沙箱"));
            }
            if !config.exclusive.is_empty() {
                origin.exclusive = config.exclusive;
            }
            if let Some(pool) = config.pool.as_deref() {
                crate::placement::affinity(pool, origin.pool.as_deref())?;
            }
            // 实际 CPU 可能精确到毫核，恢复时只比对显式覆盖，不按新建规格步长复验。
            if b.get("cpuCount")
                .is_some_and(|v| v.as_f64() != Some(origin.shape.cpu))
                || b.get("memoryMB")
                    .is_some_and(|v| v.as_i64() != Some(origin.shape.memory))
                || b.get("diskSizeMB")
                    .is_some_and(|v| v.as_i64() != Some(origin.shape.disk))
            {
                return Err(Fault::bad("请在快照恢复后单独调整规格"));
            }
            // 默认继承分支点的会话策略，只有显式传参才覆盖，避免克隆后悄然丢掉后台保护。
            if b.get("metadata").is_some() {
                origin.meta = config.meta;
            }
            origin.set_idle(b)?;
            origin.timeout = config.timeout;
            if b.get("maxLifetimeSeconds").is_some() {
                origin.max_life = config.max_life;
            }
            if b.get("renewOnActivitySeconds").is_some() {
                origin.renew_after_call = config.renew_after_call;
            }
            if b.get("pausedRetentionSeconds").is_some() {
                origin.retention = config.retention;
            }
            if b.get("autoPause").is_some() {
                origin.auto_pause = config.auto_pause;
            }
            if b.get("autoResume").is_some() {
                origin.auto_wake = config.auto_wake;
            }
            if b.get("protectBackground").is_some() {
                origin.protect_background = config.protect_background;
            }
            origin.template = row["id"].as_str().unwrap().into();
            origin.source = Some(origin.template.clone());
            origin.title = row["name"].as_str().unwrap().into();
            check_workspace(&origin, origin.shape.disk)?;
            return Ok(origin);
        }
        row
    };
    config.set_idle(b)?;
    config.template = t["id"].as_str().unwrap().into();
    config.desktop = t["builtIn"] == true && config.template == "desktop";
    config.title = t["name"].as_str().unwrap().into();
    config.build = t["build"].as_str().unwrap_or("").into();
    config.edition = t["edition"].as_str().unwrap_or(edition).into();
    config.shape = Shape::default().patch(&t)?.patch(b)?;
    config.mounts = if let Some(list) = b.get("volumeMounts") {
        let (mounts, workspace) = mount_specs(st, u, list, false).await?;
        if let Some(size) = workspace {
            if b.get("diskSizeMB").is_some() && config.shape.disk != size {
                return Err(Fault::bad("工作目录卷容量由存储卷决定，请省略 diskSizeMB"));
            }
            // 先按已有卷的配额确定工作盘规格，避免弹性上下限沿用模板的默认容量。
            config.shape.disk = size;
        }
        mounts
    } else {
        bound_mounts(st, u, &t["volumeMounts"]).await?
    };
    check_workspace(&config, config.shape.disk)?;
    if let Some(value) = b.get("autoscaling") {
        let policy = Autoscaling::parse(value, config.shape)?;
        if policy.min.patch(b)? != policy.min {
            return Err(Fault::bad("初始 CPU 和内存必须与 autoscaling.min 一致"));
        }
        config.shape = policy.min;
        config.autoscaling = Some(policy);
    }
    if config.browser && config.shape.memory < 512 {
        return Err(Fault::bad("浏览器模板至少需要 512 MiB 内存"));
    }
    if b["network"].get("allowedPorts").is_none() {
        config.network["allowedPorts"] = network(&t["network"])?["allowedPorts"].take();
    }
    config.image = t["_image"].as_str().unwrap_or("").into();
    config.artifact = serde_json::from_value(t["artifact"].clone())?;
    config.hooks = crate::builds::Hooks::parse(&t)?;
    config.ready = t["readyCommand"].as_str().unwrap_or("").into();
    config.start = t["startCommand"].as_str().unwrap_or("").into();
    config.env = stored(&t["_env"])?;
    let refs = envs(&b["secrets"])?;
    if !u.secret_access() {
        if !refs.is_empty() || !config.env.is_empty() {
            return Err(Fault::denied());
        }
        config.env_owner = u.env_id().to_owned();
    }
    config.env.extend(seal_env(st, &u.team, &b["envVars"])?);
    for (key, ref_id) in refs {
        let record = st.item(&u.team, "secret", &ref_id).await?;
        if record["_m2m"] == true {
            return Err(Fault::denied());
        }
        config.env.insert(
            key,
            format!(
                "{}:{}",
                record["id"].as_str().unwrap(),
                record["_cipher"].as_str().unwrap()
            ),
        );
    }
    if config.env.len() > 32 {
        return Err(Fault::bad("合并后的环境变量最多 32 个"));
    }
    Ok(config)
}

pub async fn create(st: &Store, u: &User, b: &V, key: Option<&str>, rid: &str) -> Result<V> {
    if key.is_some_and(|k| k.is_empty() || k.len() > 128) {
        return Err(Fault::bad("幂等键长度需在 1 到 128 之间"));
    }
    let cfg = resolve(st, u, b).await?;
    launch(st, u, cfg, key, b, rid).await
}
pub async fn launch(
    st: &Store,
    u: &User,
    cfg: Config,
    key: Option<&str>,
    b: &V,
    rid: &str,
) -> Result<V> {
    // 内部调用在解析后才设置预热、试跑标记和最终规格，按实际启动配置复核。
    check_workspace(&cfg, cfg.shape.disk)?;
    let started = scheduler::allocate(st, u, cfg, key, b, rid).await?;
    finish(st, u, started, rid).await
}
pub async fn finish(st: &Store, u: &User, started: Created, rid: &str) -> Result<V> {
    match started {
        Created::New(s, worker) => {
            Job::new(&u.team, &s.id, "start", V::Null, rid)
                .send(st, worker)
                .await
        }
        Created::Retry(mut s) => {
            // 复用首次调度，不重复执行启动命令。等待有上限，客户端可带同一键继续查询。
            let mut pause = 25;
            let until = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while s.state == "starting" && tokio::time::Instant::now() < until {
                tokio::time::sleep(std::time::Duration::from_millis(pause)).await;
                pause = (pause * 2).min(500);
                *s = st.get(&u.team, &s.id).await?;
            }
            u.check_env(&s.cfg)?;
            if !matches!(&*s.state, "paused" | "running") {
                return Err(Fault::conflict(format!(
                    "创建尚未就绪或原实例已不可用，状态为 {}",
                    s.state
                )));
            }
            Ok(s.detail(false))
        }
    }
}
