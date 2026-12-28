use crate::{model::*, quota};
use redis::aio::ConnectionManager;
use serde_json::{Value as V, json};
use sqlx::{
    PgPool, Postgres, Transaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{
    env, fs,
    io::{self, Read},
    net::Ipv4Addr,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    str::FromStr,
    sync::Arc,
    time::Duration,
};

pub type Tx<'a> = Transaction<'a, Postgres>;
pub fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.into())
}
pub fn home() -> PathBuf {
    env::current_dir().expect("working directory")
}
pub(crate) fn stateless_api() -> bool {
    env::var("OPENSANDBOX_STATELESS_API").as_deref() == Ok("1")
}
pub fn state_root() -> PathBuf {
    env::var_os("OPENSANDBOX_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".state"))
}
pub fn scope() -> String {
    env_or("OPENSANDBOX_NAMESPACE", "opensandbox")
}
pub fn node_id() -> String {
    env_or("OPENSANDBOX_NODE", "node-local")
}
pub fn run_root() -> PathBuf {
    state_root().join("runs").join(scope())
}
fn read_only_mount(file: &fs::File) -> io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // 用同一文件描述符查挂载属性，避免 Secret 轮换后检查到另一版文件。
    if unsafe { libc::fstatvfs(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init() }.f_flag & libc::ST_RDONLY != 0)
}
pub fn secret(key: &str) -> io::Result<String> {
    let Some(dir) = env::var_os("OPENSANDBOX_CONFIG_DIR") else {
        return Ok(fs::read_to_string(state_root().join(key))?.trim().into());
    };
    // 跟随链接后只信任已打开的文件，
    // 组读仅允许 root 在只读挂载上授权。
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(PathBuf::from(dir).join(key))?;
    let meta = file.metadata()?;
    let allowed = match meta.mode() & 0o7777 {
        0o400 | 0o600 => meta.uid() == 0 || meta.uid() == unsafe { libc::geteuid() },
        0o440 => meta.uid() == 0 && read_only_mount(&file)?,
        _ => false,
    };
    if !meta.is_file() || !allowed {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "凭据文件属主或权限错误",
        ));
    }
    let mut content = String::new();
    file.take(65537).read_to_string(&mut content)?;
    if content.len() > 65536 || content.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "凭据长度错误"));
    }
    Ok(content.trim().into())
}
fn service_url(variable: &str, key: &str) -> anyhow::Result<Option<String>> {
    match env::var(variable) {
        Ok(url) => Ok(Some(url)),
        Err(env::VarError::NotPresent) => match secret(key) {
            Ok(url) => Ok(Some(url)),
            Err(e) if e.kind() == io::ErrorKind::NotFound && !stateless_api() => Ok(None),
            Err(_) => anyhow::bail!("请配置 {variable} 或检查 {key} 文件"),
        },
        Err(_) => anyhow::bail!("{variable} 格式错误"),
    }
}
pub fn url(port: u16) -> String {
    format!("http://{}:{port}", Ipv4Addr::LOCALHOST)
}
pub fn port(key: &str, d: u16) -> u16 {
    env::var(key).ok().and_then(|s| s.parse().ok()).unwrap_or(d)
}
pub fn api_port() -> u16 {
    port("OPENSANDBOX_PORT", 18789)
}
pub fn worker_port() -> u16 {
    port("OPENSANDBOX_WORKER_PORT", 18790)
}
pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(200))
        .build()
        .unwrap()
}

#[derive(Clone)]
pub struct Store(Arc<Shared>);
pub struct Shared {
    pub db: PgPool,
    pub redis: ConnectionManager,
    pub ns: String,
    pub http: reqwest::Client,
    pub worker_key: String,
    pub signer: String,
    pub node: String,
    pub instance: String,
}
impl std::ops::Deref for Store {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.0
    }
}
impl Store {
    pub async fn connect(worker: bool) -> anyhow::Result<Self> {
        if !stateless_api() || env::var_os("OPENSANDBOX_CONFIG_DIR").is_none() {
            let meta = fs::metadata(state_root())?;
            anyhow::ensure!(
                meta.mode() & 0o077 == 0 && meta.uid() == unsafe { libc::geteuid() },
                "状态目录属主或权限错误"
            );
        }
        let ns = scope();
        anyhow::ensure!(
            ns.len() <= 42
                && ns.starts_with("opensandbox")
                && ns
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && safe_id(&node_id()),
            "invalid namespace or node"
        );
        let pg = match service_url("OPENSANDBOX_DATABASE_URL", "database-url")? {
            Some(dsn) => PgConnectOptions::from_str(&dsn)
                .map_err(|_| anyhow::anyhow!("PostgreSQL 地址格式错误"))?,
            None => PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port("OPENSANDBOX_PG_PORT", 15432))
                .username("opensandbox")
                .database("opensandbox")
                .password(&secret("pg-user")?),
        };
        let begin =
            format!("SET search_path TO {ns}; SET statement_timeout='8s'; SET lock_timeout='4s'");
        let db = PgPoolOptions::new()
            .max_connections(if worker { 8 } else { 12 })
            .min_connections(2)
            .acquire_timeout(Duration::from_secs(4))
            .after_connect(move |c, _| {
                let initialize = begin.clone();
                Box::pin(async move {
                    sqlx::Executor::execute(c, initialize.as_str()).await?;
                    Ok(())
                })
            })
            .connect_with(pg)
            .await?;
        // 仅单机兼容路径读取本地密码。显式配置 URL 时不能提前读取 redis-token。
        let redis_url = match service_url("OPENSANDBOX_REDIS_URL", "redis-url")? {
            Some(url) => url,
            None => format!(
                "redis://:{}@127.0.0.1:{}/0",
                secret("redis-token")?,
                port("OPENSANDBOX_REDIS_PORT", 16379)
            ),
        };
        let rc =
            redis::Client::open(redis_url).map_err(|_| anyhow::anyhow!("Redis 地址格式错误"))?;
        let redis = rc
            .get_connection_manager_with_config(
                // 响应超时不覆盖等待重连的时间。限制共享连接的退避，避免持有配额行锁等上数分钟。
                redis::aio::ConnectionManagerConfig::new()
                    .set_connection_timeout(Duration::from_secs(1))
                    .set_response_timeout(Duration::from_secs(2))
                    .set_max_delay(150)
                    .set_number_of_retries(1),
            )
            .await?;
        let s = Self(Arc::new(Shared {
            db,
            redis,
            ns,
            http: http(),
            worker_key: secret("worker.key")?,
            signer: secret("session.key")?,
            node: node_id(),
            instance: random(12),
        }));
        if stateless_api() {
            // 数据库结构由 Worker 迁移，API 角色只需业务读写权限。迁移未完成时拒绝接流量。
            sqlx::raw_sql(
                "SELECT data FROM settings LIMIT 0;
                 SELECT quota FROM teams LIMIT 0;
                 SELECT pool,heartbeat,revision FROM nodes LIMIT 0;
                 SELECT cancel_requested FROM sessions LIMIT 0;
                 SELECT trace,outcome FROM requests LIMIT 0;
                 SELECT revision FROM spending_budgets LIMIT 0;
                 SELECT sid FROM egress_blocks LIMIT 0;",
            )
            .execute(&s.db)
            .await?;
        } else {
            s.migrate().await?;
        }
        Ok(s)
    }

    async fn migrate(&self) -> anyhow::Result<()> {
        // API 副本可并行启动，只有迁移阶段需要同一命名空间的事务锁。
        let mut tx = self.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&self.ns)
            .execute(&mut *tx)
            .await?;
        // 同版重启不能重复 ALTER 正在服务的表，否则可能和 Worker 的跨表查询死锁。
        // 在命名空间锁内按实际 SQL 识别版本；标记随迁移一起提交，失败后仍能完整重试。
        let scripts = [
            include_str!("schema.sql"),
            include_str!("builds/online.sql"),
            include_str!("event_shards.sql"),
            crate::runtime_logs::SCHEMA,
            include_str!("billing.sql"),
        ];
        let revision = digest(scripts.join("\0"));
        let initialized: bool = sqlx::query_scalar("SELECT to_regclass('settings') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
        let current = initialized && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM settings WHERE name='schemaRevision' AND data=to_jsonb($1::text))",
        )
        .bind(&revision)
        .fetch_one(&mut *tx)
        .await?;
        if !current {
            sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS {}", self.ns))
                .execute(&mut *tx)
                .await?;
            for script in scripts {
                sqlx::raw_sql(script).execute(&mut *tx).await?;
            }
            sqlx::query("INSERT INTO settings VALUES('schemaRevision',to_jsonb($1::text)) ON CONFLICT(name) DO UPDATE SET data=EXCLUDED.data")
                .bind(&revision)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO settings VALUES('quotas',$1) ON CONFLICT DO NOTHING")
            .bind(quota::defaults())
            .execute(&mut *tx)
            .await?;
        for (login, title) in [("demo", "默认工作区"), ("other", "协作工作区")] {
            let aid = format!("acct-{login}");
            sqlx::query("INSERT INTO accounts(id,login,title,limits,created) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
                .bind(&aid).bind(login).bind(title).bind(quota::defaults()).bind(now()).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO teams VALUES($1,$2,$3,'performance',true,$4) ON CONFLICT DO NOTHING",
            )
            .bind(login)
            .bind(aid)
            .bind(title)
            .bind(now())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub fn key(&self, s: &str) -> String {
        format!("{}:{s}", self.ns)
    }
    pub async fn item(&self, team: &str, kind: &str, key: &str) -> Result<V> {
        Ok(sqlx::query_scalar("SELECT data FROM objects WHERE team=$1 AND kind=$2 AND (id=$3 OR name=$3) ORDER BY (id=$3) DESC LIMIT 1")
            .bind(team).bind(kind).bind(key).fetch_one(&self.db).await?)
    }
    pub async fn items(&self, team: &str, kind: &str) -> Result<Vec<V>> {
        Ok(sqlx::query_scalar(
            "SELECT data FROM objects WHERE team=$1 AND kind=$2 ORDER BY created DESC",
        )
        .bind(team)
        .bind(kind)
        .fetch_all(&self.db)
        .await?)
    }
    pub async fn add(
        tx: &mut Tx<'_>,
        u: &User,
        kind: &str,
        uid: &str,
        name: &str,
        body: V,
    ) -> Result<V> {
        let ts = now();
        let obj = merge(
            body,
            json!({"id":uid,"name":name,"createdAt":ts,"updatedAt":ts,"team":u.team,"kind":kind}),
        );
        sqlx::query("INSERT INTO objects VALUES($1,$2,$3,$4,$5,$6,$7,$7)")
            .bind(uid)
            .bind(&u.account)
            .bind(&u.team)
            .bind(kind)
            .bind(name)
            .bind(&obj)
            .bind(ts)
            .execute(&mut **tx)
            .await?;
        Ok(obj)
    }
    pub async fn update(&self, team: &str, kind: &str, uid: &str, patch: V) -> Result<V> {
        let ts = now();
        Ok(sqlx::query_scalar(
            "UPDATE objects SET data=data || $4,updated=$5,name=COALESCE($4::jsonb->>'name',name)
            WHERE team=$1 AND kind=$2 AND id=$3 RETURNING data",
        )
        .bind(team)
        .bind(kind)
        .bind(uid)
        .bind(merge(patch, json!({"updatedAt":ts})))
        .bind(ts)
        .fetch_one(&self.db)
        .await?)
    }
    pub async fn remove(&self, team: &str, kind: &str, uid: &str) -> Result<()> {
        sqlx::query("DELETE FROM objects WHERE team=$1 AND kind=$2 AND id=$3 RETURNING id")
            .bind(team)
            .bind(kind)
            .bind(uid)
            .fetch_one(&self.db)
            .await?;
        Ok(())
    }
    pub async fn get(&self, team: &str, sid: &str) -> Result<Session> {
        let v: V = sqlx::query_scalar(
            "SELECT doc FROM sessions WHERE id=$1 AND team=$2 AND state<>'deleted'",
        )
        .bind(sid)
        .bind(team)
        .fetch_one(&self.db)
        .await?;
        Ok(serde_json::from_value(v)?)
    }
    pub async fn list(&self, team: Option<&str>, node: Option<&str>) -> Result<Vec<Session>> {
        let rows: Vec<V> = sqlx::query_scalar(
            "SELECT doc FROM sessions WHERE state<>'deleted' AND ($1::text IS NULL OR team=$1)
            AND ($2::text IS NULL OR node=$2) ORDER BY created DESC,id",
        )
        .bind(team)
        .bind(node)
        .fetch_all(&self.db)
        .await?;
        rows.into_iter()
            .map(|v| Ok(serde_json::from_value(v)?))
            .collect()
    }
    pub async fn save(
        &self,
        s: &mut Session,
        state: &str,
        action: &str,
        rid: &str,
        ms: i32,
    ) -> Result<()> {
        let mut tx = self.db.begin().await?;
        Self::transition(&mut tx, s, state, action, rid, ms).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn transition(
        tx: &mut Tx<'_>,
        s: &mut Session,
        state: &str,
        action: &str,
        rid: &str,
        ms: i32,
    ) -> Result<()> {
        let t = now();
        // 所有入口（含恢复与续租）在同一持久化边界裁剪期限。墓碑的幂等保留独立计算。
        if let Some(end) = s.life_limit() {
            if state == "running" {
                s.deadline = s.deadline.min(end);
            }
            if matches!(state, "paused" | "failed" | "interrupted") {
                s.expires = s.expires.min(end);
            }
        }
        // 结算上个区间时从数据库读取变更前的实际规格。
        // 预热空位与交付后的计算分段计量，计量类型取交接前的会话记录。
        if s.metered > 0.
            && (action == "delete_stopped"
                || matches!(
                    state,
                    "paused" | "deleted" | "failed" | "resizing" | "starting"
                ))
        {
            sqlx::query("INSERT INTO usage_intervals(team,sid,since,until,cpu,memory_mb,disk_mb,template,phase,rid,scale_pool,ceiling_cpu,ceiling_memory_mb)
                SELECT $1,$2,$3,$4,(doc#>>'{cfg,shape,cpuCount}')::float8,(doc#>>'{cfg,shape,memoryMB}')::bigint,
                (doc#>>'{cfg,shape,diskSizeMB}')::bigint,template,billing_phase(doc),$5,
                CASE WHEN doc->'cfg' ? 'autoscaling' THEN (SELECT pool FROM nodes WHERE id=sessions.node) END,
                (doc#>>'{cfg,autoscaling,max,cpuCount}')::float8,(doc#>>'{cfg,autoscaling,max,memoryMB}')::bigint
                FROM sessions WHERE team=$1 AND id=$2")
                .bind(&s.team)
                .bind(&s.id)
                .bind(s.metered)
                .bind(t)
                .bind(rid)
                .execute(&mut **tx)
                .await?;
            let duration = (t - s.metered).max(0.);
            if s.state == "warm" && state == "starting" {
                // 预热已在上方独立结算，实例运行时长只从本次领取起算。
                s.startup["prewarmSeconds"] = json!(duration);
            } else {
                s.elapsed += duration;
            }
            s.metered = 0.;
        }
        if matches!(state, "running" | "warm") && s.metered == 0. {
            s.metered = t;
        }
        if state != s.state {
            s.changed = t;
        }
        if s.state == "resizing"
            && state == "running"
            && let Some(change) = &s.last_resize
        {
            // 与会话完成状态一起提交。回读旧值才退款，成功后脱离临时标记以免被下轮回滚误删。
            let sql = if change.target == s.cfg.shape {
                "UPDATE admissions SET resize_sid=NULL WHERE resize_sid=$1"
            } else {
                "DELETE FROM admissions WHERE resize_sid=$1"
            };
            sqlx::query(sql).bind(&s.id).execute(&mut **tx).await?;
        }
        s.state = state.into();
        let prior = s.revision;
        s.revision += 1;
        let r = s.reservation();
        // 故障恢复与正常请求都必须持有当前版本，迟到的旧副本不能回写过期状态。
        let updated = sqlx::query(
            "UPDATE sessions SET doc=$1,revision=revision+1,state=$2,changed=$3,active=$4,
            cpu=$5,memory_mb=$6,disk_mb=$7,expires=$8 WHERE id=$9 AND team=$10 AND revision=$11",
        )
        .bind(json!(&s))
        .bind(state)
        .bind(s.changed)
        .bind(s.active())
        .bind(r.cpu)
        .bind(r.memory)
        .bind(r.disk)
        .bind(s.expires)
        .bind(&s.id)
        .bind(&s.team)
        .bind(prior)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(Fault::conflict("会话版本变化，请刷新"));
        }
        // 浅休眠保留运行代次，也要与暂停一样在会话行锁下撤权，防止唤醒后恢复旧分享。
        // 删除流程先生成回执清单，再在同一事务撤销入口。
        if matches!(
            state,
            "pausing" | "paused" | "deleted" | "failed" | "interrupted"
        ) || action == "light_sleep"
        {
            sqlx::query("DELETE FROM port_grants WHERE team=$1 AND sid=$2")
                .bind(&s.team)
                .bind(&s.id)
                .execute(&mut **tx)
                .await?;
        } else if action == "update" {
            sqlx::query("DELETE FROM port_grants WHERE team=$1 AND sid=$2 AND NOT ($3::jsonb @> jsonb_build_array(port))")
                .bind(&s.team).bind(&s.id).bind(&s.cfg.network["allowedPorts"]).execute(&mut **tx).await?;
        }
        if state == "deleted" {
            // 回执与墓碑在同一事务发布，失败或回滚不能对外显示完成。
            sqlx::query("UPDATE deletion_receipts SET completed=$1,phase='done',retry_at=NULL,fault=NULL WHERE sid=$2")
                .bind(t).bind(&s.id).execute(&mut **tx).await?;
        }
        if !action.is_empty() {
            Self::event(tx, s, action, rid, ms).await?;
        }
        Ok(())
    }
    pub async fn event(
        tx: &mut Tx<'_>,
        s: &Session,
        action: &str,
        rid: &str,
        ms: i32,
    ) -> Result<()> {
        sqlx::query("INSERT INTO events(ts,team,sid,template,action,state,ms,rid) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(now()).bind(&s.team).bind(&s.id).bind(&s.cfg.template).bind(action).bind(&s.state).bind(ms).bind(rid)
            .execute(&mut **tx).await?;
        Ok(())
    }
    pub async fn audit(
        &self,
        u: &User,
        action: &str,
        target: &str,
        detail: &str,
        rid: &str,
    ) -> Result<()> {
        let mut tx = self.db.begin().await?;
        audit_tx(&mut tx, u, action, target, detail, rid).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub async fn audit_tx(
    tx: &mut Tx<'_>,
    u: &User,
    action: &str,
    target: &str,
    detail: &str,
    rid: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit(ts,team,actor,action,target,detail,rid) VALUES($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(now())
    .bind(&u.team)
    .bind(&u.actor)
    .bind(action)
    .bind(target)
    .bind(detail.chars().take(600).collect::<String>())
    .bind(rid)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
