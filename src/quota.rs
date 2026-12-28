use serde_json::{Value as V, json};
pub fn defaults() -> V {
    json!({
        "templates":5,"sessions":6,"active":2,"cpuCount":4,"memoryMB":4096,"diskSizeMB":4096,
        "concurrency":8,"coresPerMinute":60,"snapshotMB":8192,"snapshots":20,"volumes":8,"volumeMB":2048,"keys":20,"domains":5,"teams":5
    })
}

use crate::{
    gateway::Call,
    model::*,
    store::{Store, Tx, audit_tx},
};

const TEAM_METRICS: [&str; 7] = [
    "sessions",
    "active",
    "cpuCount",
    "memoryMB",
    "diskSizeMB",
    "coresPerMinute",
    "concurrency",
];
const CLASSES: [&str; 5] = [
    "createConcurrency",
    "restoreConcurrency",
    "commandConcurrency",
    "watchConcurrency",
    "snapshotConcurrency",
];

pub fn maximum() -> V {
    json!({
        "templates":500,"sessions":1000,"active":256,"cpuCount":512,"memoryMB":1048576,
        "diskSizeMB":4194304,"concurrency":1024,"coresPerMinute":10000,
        "snapshotMB":4194304,"snapshots":500,"volumes":100,"volumeMB":65536,"keys":200,"domains":100,"teams":100
    })
}
pub fn validate(key: &str, value: &V) -> Result<f64> {
    let step = if key == "cpuCount" { 0.25 } else { 1. };
    let max = maximum()[key]
        .as_f64()
        .ok_or_else(|| Fault::bad("未知配额项"))?;
    let target = value.as_f64().unwrap_or_default();
    if !(step..=max).contains(&target) || (target / step).fract() != 0. {
        return Err(Fault::bad(format!("申请步长为 {step}，上限为 {max}")));
    }
    Ok(target)
}
pub fn allowed(limits: &V, key: &str) -> f64 {
    limits[key].as_f64().unwrap_or_default()
}

pub const SESSION_QUEUE: i64 = 4;

pub(crate) fn effective(account: &V, overrides: &V) -> V {
    let mut limits = json!({});
    for key in TEAM_METRICS {
        limits[key] = overrides.get(key).unwrap_or(&account[key]).clone();
    }
    limits["reservedActive"] = json!(allowed(overrides, "reservedActive"));
    // 分项只在工作区并发内分配。降低总并发时保留原配置，恢复后自动生效。
    for key in CLASSES {
        let total = allowed(&limits, "concurrency");
        limits[key] = json!(overrides[key].as_f64().unwrap_or(total).min(total));
    }
    limits
}

pub async fn set_team(
    st: &Store,
    u: &User,
    aid: &str,
    team: &str,
    body: &V,
    rid: &str,
) -> Result<V> {
    let reason = if u.admin() {
        u.root()?;
        label(body, "reason", 300)?
    } else if u.owner() && u.account == aid {
        "所有者调整"
    } else {
        return Err(Fault::denied());
    };
    let patch = body["limits"]
        .as_object()
        .filter(|o| !o.is_empty())
        .ok_or_else(|| Fault::bad("请指定要调整的工作区配额"))?;
    let mut tx = st.db.begin().await?;
    // 与审批和分配共用账号锁。URL 中的工作区必须属于目标账号，不能只靠当前登录态。
    let account = account_lock(&mut tx, aid, false).await?;
    let mut overrides: V =
        sqlx::query_scalar("SELECT quota FROM teams WHERE account=$1 AND id=$2 FOR UPDATE")
            .bind(aid)
            .bind(team)
            .fetch_one(&mut *tx)
            .await?;
    let mut prior = json!({});
    for (key, value) in patch {
        let cap = if CLASSES.contains(&key.as_str()) {
            "concurrency"
        } else if key == "reservedActive" {
            "active"
        } else if TEAM_METRICS.contains(&key.as_str()) {
            key.as_str()
        } else {
            return Err(Fault::bad("不支持该工作区配额项"));
        };
        prior[key] = overrides[key].clone();
        if let Some(expected) = body["expected"].get(key)
            && expected.as_f64() != overrides[key].as_f64()
        {
            return Err(Fault::conflict("工作区配额已变化，请刷新后重试"));
        }
        // 空值恢复继承；显式的零允许停止一类新增操作，已运行的实例仍可退出。
        if value.is_null() {
            overrides.as_object_mut().unwrap().remove(key);
        } else {
            let max = allowed(&account, cap);
            let step = if matches!(cap, "cpuCount" | "coresPerMinute") {
                0.25
            } else {
                1.
            };
            if !value
                .as_f64()
                .is_some_and(|v| (0.0..=max).contains(&v) && (v / step).fract() == 0.)
            {
                return Err(Fault::bad(format!(
                    "{key} 需在 0 到账号上限 {max} 之间，步长为 {step}"
                )));
            }
            overrides[key] = value.clone();
        }
    }
    if patch.contains_key("reservedActive") || patch.contains_key("active") {
        let reserved = allowed(&overrides, "reservedActive");
        let total = allowed(&account, "active");
        if reserved > overrides["active"].as_f64().unwrap_or(total) {
            return Err(Fault::bad("预留运行名额不能超过工作区上限"));
        }
        let others: f64 = sqlx::query_scalar(
            "SELECT coalesce(sum((quota->>'reservedActive')::float8),0)
            FROM teams WHERE account=$1 AND id<>$2",
        )
        .bind(aid)
        .bind(team)
        .fetch_one(&mut *tx)
        .await?;
        if reserved + others > total {
            return Err(Fault::bad(format!(
                "账号最多还能为这个工作区预留 {} 个运行名额",
                total - others
            )));
        }
    }
    sqlx::query("UPDATE teams SET quota=$3 WHERE account=$1 AND id=$2")
        .bind(aid)
        .bind(team)
        .bind(&overrides)
        .execute(&mut *tx)
        .await?;
    audit_tx(
        &mut tx,
        &User {
            team: team.into(),
            ..u.clone()
        },
        "quota.team",
        team,
        &format!("{reason} · {prior} → {}", body["limits"]),
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"id":team,"limits":effective(&account,&overrides),"overrides":overrides}))
}

pub async fn account_lock(tx: &mut Tx<'_>, aid: &str, admit: bool) -> Result<V> {
    let (limits, enabled, blocked): (V, bool, bool) =
        sqlx::query_as("SELECT limits,enabled,blocked FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(aid)
            .fetch_one(&mut **tx)
            .await?;
    if admit && (!enabled || blocked) {
        return Err(Fault::new(403, "frozen", "账号已暂停新增资源"));
    }
    Ok(limits)
}

pub async fn resource(tx: &mut Tx<'_>, aid: &str, kind: &str, mb: i64) -> Result<()> {
    let limits = account_lock(tx, aid, true).await?;
    let metric = match kind {
        "template" => "templates",
        "snapshot" => "snapshots",
        "key" => "keys",
        "volume" => "volumes",
        "domain" => "domains",
        "team" => "teams",
        _ => return Err(Fault::bad("资源类型不支持")),
    };
    let (n, total) = if kind == "team" {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM teams WHERE account=$1")
            .bind(aid)
            .fetch_one(&mut **tx)
            .await?;
        (n, 0)
    } else {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*),coalesce(sum((data->>'sizeMB')::int),0)
            FROM objects WHERE account=$1 AND kind=$2",
        )
        .bind(aid)
        .bind(kind)
        .fetch_one(&mut **tx)
        .await?
    };
    if n as f64 >= allowed(&limits, metric) {
        return Err(Fault::quota(metric));
    }
    let capacity = if kind == "snapshot" {
        "snapshotMB"
    } else {
        "volumeMB"
    };
    if matches!(kind, "volume" | "snapshot") && (total + mb) as f64 > allowed(&limits, capacity) {
        return Err(Fault::quota(capacity));
    }
    Ok(())
}

// 在 Redis 服务器时间上维护带截止时间的请求集合。相同账号跨 API 副本共享并发，
// 每个会话的排队深度单独受限。控制台审批与退出入口不占用执行额度。
const RESERVE: &str = r#"
local t = redis.call('TIME')
local ms = t[1]*1000 + math.floor(t[2]/1000)
for i=1,#KEYS do
  redis.call('ZREMRANGEBYSCORE',KEYS[i],'-inf',ms)
  if redis.call('ZCARD',KEYS[i]) >= tonumber(ARGV[i+1]) then return i end
end
for i=1,#KEYS do
  redis.call('ZADD',KEYS[i],ms+240000,ARGV[1])
  redis.call('PEXPIRE',KEYS[i],245000)
end
return 0
"#;
pub struct Permit {
    redis: redis::aio::ConnectionManager,
    keys: Vec<String>,
    rid: String,
}
fn inflight(st: &Store, aid: &str, team: &str, class: &str) -> String {
    // 监控只扫描 inflight:* 账号键；分项使用独立前缀避免一个请求被多次汇总。
    if team.is_empty() {
        return st.key(&format!("inflight:{{{aid}}}"));
    }
    let mut key = st.key(&format!("team-inflight:{{{aid}}}:{team}"));
    if !class.is_empty() {
        key.push_str(&format!(":{class}"));
    }
    key
}

impl Permit {
    pub async fn for_request(c: &Call) -> Result<Self> {
        // 只按网关规范化后的路由分类，不允许调用方自行选择较宽松的并发组。
        let path: Vec<_> = c.path.split('/').skip(1).collect();
        let class = match (c.method.as_str(), path.as_slice()) {
            ("POST", ["sandboxes"]) | ("POST" | "PATCH", ["console", "templates", ..]) => {
                "createConcurrency"
            }
            ("POST", ["sandboxes", _, "connect" | "resume"]) => "restoreConcurrency",
            ("POST", ["sandboxes", _, "snapshots"]) => "snapshotConcurrency",
            // 子任务会在独立实例执行，不能以一次父实例调用绕过新建或命令并发上限。
            ("POST", ["sandboxes", _, "subtasks"] | ["console", "sandboxes", _, "subtasks"]) => {
                return Self::admit(
                    &c.st,
                    &c.user,
                    &c.sid,
                    &c.rid,
                    &["commandConcurrency", "createConcurrency"],
                )
                .await;
            }
            // 一次分叉既要拍快照也要创建分支，但只占一个工作区总并发。
            ("POST", ["sandboxes", _, "fork"]) => {
                return Self::admit(
                    &c.st,
                    &c.user,
                    &c.sid,
                    &c.rid,
                    &["snapshotConcurrency", "createConcurrency"],
                )
                .await;
            }
            ("POST", ["process.Process", "Connect"])
            | ("GET", ["sandboxes", _, "commands", ..])
            | ("POST", ["filesystem.Filesystem", "WatchDir"]) => "watchConcurrency",
            (
                "POST",
                ["execute"] | ["process.Process", "Start"] | ["console", "sandboxes", _, "tool"],
            ) => "commandConcurrency",
            _ => "",
        };
        Self::operation(&c.st, &c.user, &c.sid, &c.rid, class).await
    }
    pub async fn take(st: &Store, u: &User, sid: &str, rid: &str) -> Result<Self> {
        Self::admit(st, u, sid, rid, &[]).await
    }
    pub async fn operation(
        st: &Store,
        u: &User,
        sid: &str,
        rid: &str,
        class: &str,
    ) -> Result<Self> {
        if class.is_empty() {
            Self::take(st, u, sid, rid).await
        } else {
            Self::admit(st, u, sid, rid, &[class]).await
        }
    }
    async fn admit(st: &Store, u: &User, sid: &str, rid: &str, classes: &[&str]) -> Result<Self> {
        // 共享锁只跨一次 Redis 准入，不贯穿任务执行。调整上限提交后旧值不能迟到占位。
        let mut tx = st.db.begin().await?;
        let (account, overrides): (V, V) = sqlx::query_as(
            "SELECT a.limits,t.quota FROM accounts a JOIN teams t ON a.id=t.account
            WHERE a.id=$1 AND t.id=$2 AND a.enabled AND t.enabled FOR SHARE OF a,t",
        )
        .bind(&u.account)
        .bind(&u.team)
        .fetch_one(&mut *tx)
        .await?;
        let limits = effective(&account, &overrides);
        let mut checks = vec![
            (
                inflight(st, &u.account, "", ""),
                allowed(&account, "concurrency") as i64,
                "account",
            ),
            (
                inflight(st, &u.account, &u.team, ""),
                allowed(&limits, "concurrency") as i64,
                "concurrency",
            ),
        ];
        for &class in classes {
            checks.push((
                inflight(st, &u.account, &u.team, class),
                allowed(&limits, class) as i64,
                class,
            ));
        }
        if !sid.is_empty() {
            checks.push((
                st.key(&format!("queue:{{{}}}:{sid}", u.account)),
                SESSION_QUEUE,
                "queue",
            ));
        }
        let permit = Self::reserve(st, rid, checks).await?;
        tx.commit().await?;
        Ok(permit)
    }
    // 长流和快照上传占满常规并发后，仍要允许暂停、释放和结束进程。
    pub async fn control(st: &Store, u: &User, sid: &str, rid: &str) -> Result<Self> {
        Self::reserve(
            st,
            rid,
            vec![
                (
                    st.key(&format!("control:inflight:{{{}}}", u.account)),
                    4,
                    "account",
                ),
                (
                    st.key(&format!("control:queue:{{{}}}:{sid}", u.account)),
                    2,
                    "queue",
                ),
            ],
        )
        .await
    }
    async fn reserve(st: &Store, rid: &str, checks: Vec<(String, i64, &str)>) -> Result<Self> {
        let mut redis = st.redis.clone();
        let script = redis::Script::new(RESERVE);
        let mut req = script.prepare_invoke();
        req.arg(rid);
        for (key, max, _) in &checks {
            req.key(key).arg(*max);
        }
        let blocked: usize = req.invoke_async(&mut redis).await?;
        if blocked != 0 {
            return Err(match checks[blocked - 1].2 {
                "account" => Fault::quota("concurrency"),
                "queue" => Fault::new(
                    429,
                    "queue",
                    "该沙箱的并发队列已满，请等待其他请求结束后重试",
                ),
                key => Fault::limit(key, true),
            });
        }
        Ok(Self {
            redis,
            keys: checks.into_iter().map(|v| v.0).collect(),
            rid: rid.into(),
        })
    }
    pub async fn renew(&mut self) -> Result<()> {
        // 只延长已占用的名额。断开或丢失租约后不能悄悄插回队列导致超配。
        let script = redis::Script::new(
            r#"
local t = redis.call('TIME')
local ms = t[1]*1000 + math.floor(t[2]/1000)
for i=1,#KEYS do
  if tonumber(redis.call('ZSCORE',KEYS[i],ARGV[1]) or 0)<=ms then return 0 end
end
for i=1,#KEYS do
  redis.call('ZADD',KEYS[i],'XX',ms+240000,ARGV[1])
  redis.call('PEXPIRE',KEYS[i],245000)
end
return 1"#,
        );
        let mut req = script.prepare_invoke();
        for k in &self.keys {
            req.key(k);
        }
        if req
            .arg(&self.rid)
            .invoke_async::<i32>(&mut self.redis)
            .await?
            != 1
        {
            return Err(Fault::quota("concurrency"));
        }
        Ok(())
    }
    pub async fn release(mut self) {
        let mut p = redis::pipe();
        p.atomic();
        for k in self.keys.drain(..) {
            p.zrem(k, &self.rid).ignore();
        }
        if p.query_async::<()>(&mut self.redis).await.is_err() {
            tracing::warn!("permit will expire");
        }
    }
}

// 准入和仪表使用同一口径。空 ID 行表示整个账号；暂停归还运行名额，自动伸缩实例保留 CPU 和内存上限直至删除。
// 变配和唤醒先排除原实例，再由调度器加入目标规格，避免同一会话被重复统计。
pub async fn allocations<'e>(
    db: impl sqlx::PgExecutor<'e>,
    aid: &str,
    only: Option<&str>,
    exclude: &str,
) -> Result<Vec<(String, String, V, V)>> {
    let rows=sqlx::query_as(
        // 源端密封到目标接管期间，租户仍持有原名额。有效预留只补齐暂停窗口，不重复计活跃资源。
        "WITH moving AS (
          SELECT sid FROM pressure_reservations WHERE expires>extract(epoch FROM statement_timestamp())
         ), reserved AS (
          SELECT t.id,greatest((t.quota->>'reservedActive')::float8 -
            (SELECT count(*) FROM sessions WHERE team=t.id AND
              (active OR (state='paused' AND id IN (SELECT sid FROM moving)))),0) AS free
          FROM teams t WHERE t.account=$1 AND t.quota ? 'reservedActive' AND ($2::text IS NULL OR t.id<>$2)
         )
         SELECT q.id,q.name,q.quota,jsonb_build_object(
         'heldActive',(SELECT coalesce(sum(free),0) FROM reserved WHERE id<>q.id),
         'sessions',count(s.id),'active',count(*) FILTER (WHERE s.active OR moving.sid IS NOT NULL),
         'cpuCount',coalesce(sum(s.cpu) FILTER (WHERE s.active OR moving.sid IS NOT NULL OR s.doc->'cfg' ? 'autoscaling'),0),
         'memoryMB',coalesce(sum(s.memory_mb) FILTER (WHERE s.active OR moving.sid IS NOT NULL OR s.doc->'cfg' ? 'autoscaling'),0),
         'diskSizeMB',coalesce(sum(s.disk_mb),0),
         'coresPerMinute',(SELECT coalesce(sum(cores),0) FROM admissions
             WHERE account=$1 AND ts > extract(epoch FROM statement_timestamp())-60
             AND (q.id='' OR team=q.id)))
         FROM (SELECT '' AS id,'' AS name,'{}'::jsonb AS quota UNION ALL
               SELECT id,name,quota FROM teams WHERE account=$1 AND ($2::text IS NULL OR id=$2)) q
         LEFT JOIN sessions s ON s.account=$1 AND (q.id='' OR s.team=q.id) AND s.id<>$3 AND s.state<>'deleted'
         LEFT JOIN moving ON moving.sid=s.id AND s.state='paused'
         GROUP BY q.id,q.name,q.quota ORDER BY q.id='',q.name"
    ).bind(aid).bind(only).bind(exclude).fetch_all(db).await?;
    Ok(rows)
}

pub async fn summary(st: &Store, aid: &str) -> Result<V> {
    let (limits, defaults): (V, V) = sqlx::query_as(
        "SELECT limits,(SELECT data FROM settings WHERE name='quotas') FROM accounts WHERE id=$1",
    )
    .bind(aid)
    .fetch_one(&st.db)
    .await?;
    let mut rows = allocations(&st.db, aid, None, "").await?;
    let (_, _, _, mut used) = rows.pop().ok_or_else(Fault::absent)?;
    used["teams"] = json!(rows.len());
    let obj:V=sqlx::query_scalar("SELECT jsonb_build_object(
        'templates',count(*) FILTER (WHERE kind='template'),
        'keys',count(*) FILTER (WHERE kind='key'),'domains',count(*) FILTER (WHERE kind='domain'),
        'snapshots',count(*) FILTER (WHERE kind='snapshot'),'volumes',count(*) FILTER (WHERE kind='volume'),
        'snapshotMB',coalesce(sum((data->>'sizeMB')::int) FILTER (WHERE kind='snapshot'),0),
        'volumeMB',coalesce(sum((data->>'sizeMB')::int) FILTER (WHERE kind='volume'),0))
        FROM objects WHERE account=$1").bind(aid).fetch_one(&st.db).await?;
    // 一次读取账号、工作区和分项并发。与发放租约一样使用 Redis 的时间，过期项不占用量。
    let script = redis::Script::new(
        r#"
local t = redis.call('TIME')
local ms = t[1]*1000 + math.floor(t[2]/1000)
local counts = {}
for i=1,#KEYS do counts[i] = redis.call('ZCOUNT',KEYS[i],'('..ms,'+inf') end
return counts"#,
    );
    let mut count = script.prepare_invoke();
    count.key(inflight(st, aid, "", ""));
    for (team, _, _, _) in &rows {
        count.key(inflight(st, aid, team, ""));
        for key in CLASSES {
            count.key(inflight(st, aid, team, key));
        }
    }
    let counts: Vec<usize> = count.invoke_async(&mut st.redis.clone()).await?;
    let mut counts = counts.into_iter();
    used["concurrency"] = json!(counts.next());
    let mut teams = vec![];
    for (id, name, overrides, mut usage) in rows {
        usage["reservedActive"] =
            json!(allowed(&usage, "active").min(allowed(&overrides, "reservedActive")));
        usage["concurrency"] = json!(counts.next());
        for key in CLASSES {
            usage[key] = json!(counts.next());
        }
        teams.push(
            json!({"id":id,"name":name,"limits":effective(&limits,&overrides),
            "overrides":overrides,"usage":usage}),
        );
    }
    Ok(
        json!({"account":aid,"limits":limits,"usage":merge(used,obj),"defaults":defaults,
        "max":maximum(),"teams":teams}),
    )
}

pub async fn team_summary(st: &Store, u: &User, team: &str) -> Result<V> {
    // 只向成员返回当前授权的工作区，隐藏其他工作区占用和预留的运行名额。
    if !u.owner() && u.team != team {
        return Err(Fault::denied());
    }
    let mut data = summary(st, &u.account).await?;
    let row = data["teams"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|t| t["id"] == team)
        .ok_or_else(Fault::absent)?;
    if !u.owner() {
        row["usage"].as_object_mut().unwrap().remove("heldActive");
    }
    Ok(row.take())
}

pub async fn applications(st: &Store, viewer: &User, aid: Option<&str>) -> Result<V> {
    // 管理员下钻到单一账号时也会带 aid。按访问者权限脱敏，保留内部值班追溯所需的真实审批人。
    let items:Vec<V>=sqlx::query_scalar("SELECT to_jsonb(a) || jsonb_build_object('login',u.login,'title',u.title,
        'reviewer',CASE WHEN NOT $2 AND a.reviewer LIKE 'operator/%' THEN 'operator/oncall' ELSE a.reviewer END,
        'actual',u.limits->a.metric,'teamName',t.name) FROM applications a JOIN accounts u ON a.account=u.id
        JOIN teams t ON t.id=a.team WHERE ($1::text IS NULL OR a.account=$1)
        ORDER BY (a.status='pending') DESC, a.created DESC LIMIT 500").bind(aid).bind(viewer.admin()).fetch_all(&st.db).await?;
    Ok(json!(items))
}

pub async fn apply(st: &Store, u: &User, body: &V, rid: &str) -> Result<V> {
    let key = label(body, "metric", 40)?;
    let target = validate(key, &body["target"])?;
    let reason = label(body, "reason", 300)?;
    let usage = summary(st, &u.account).await?["usage"][key]
        .as_f64()
        .unwrap_or_default();
    let mut tx = st.db.begin().await?;
    let limits = account_lock(&mut tx, &u.account, false).await?;
    let current = allowed(&limits, key);
    if target <= current {
        return Err(Fault::bad("申请值必须大于当前额度"));
    }
    let uid = id("QA");
    let item:Option<V>=sqlx::query_scalar("INSERT INTO applications AS a(id,account,team,metric,current_value,target,used,reason,created)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING RETURNING to_jsonb(a)")
        .bind(&uid).bind(&u.account).bind(&u.team).bind(key).bind(current).bind(target).bind(usage).bind(reason)
        .bind(now()).fetch_optional(&mut *tx).await?;
    let item = item.ok_or_else(|| Fault::conflict("该配额项已有申请待审批"))?;
    audit_tx(
        &mut tx,
        u,
        "quota.apply",
        &uid,
        &format!("{key} {current} → {target}"),
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(item)
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.keys.is_empty() {
            return;
        }
        let mut rc = self.redis.clone();
        let mut batch = redis::pipe();
        batch.atomic();
        for key in self.keys.drain(..) {
            batch.zrem(key, &self.rid).ignore();
        }
        tokio::spawn(async move {
            let _ = batch.query_async::<()>(&mut rc).await;
        });
    }
}

pub async fn decide(st: &Store, u: &User, uid: &str, body: &V, rid: &str) -> Result<V> {
    let state = if u.admin() {
        u.reviewer()?;
        label(body, "status", 16)?
    } else {
        "withdrawn"
    };
    if u.admin() && !matches!(state, "approved" | "rejected") {
        return Err(Fault::bad("审批状态无效"));
    }
    let comment = if u.admin() {
        label(body, "review", 300)?
    } else {
        "用户撤回"
    };
    // 行锁串行竞争审批。额度、决定、审计在同一事务提交，失败后不会出现半生效的申请。
    let mut tx = st.db.begin().await?;
    let (account, team, key, current, target, status): (String, String, String, f64, f64, String) =
        sqlx::query_as(
            "SELECT account,team,metric,current_value,target,status FROM applications
         WHERE id=$1 AND ($2::text IS NULL OR account=$2) FOR UPDATE",
        )
        .bind(uid)
        .bind((!u.admin()).then_some(&u.account))
        .fetch_one(&mut *tx)
        .await?;
    if status != "pending" {
        return Err(Fault::conflict("该申请已处理"));
    }
    let mut limits = account_lock(&mut tx, &account, false).await?;
    let mut value = allowed(&limits, &key);
    if state == "approved" {
        let actual = if body["approved"].is_null() {
            target
        } else {
            validate(&key, &body["approved"])?
        };
        if value != current || actual <= value || actual > target {
            return Err(Fault::conflict("原额度已变化或批准值不在申请范围内"));
        }
        value = actual;
        limits[&key] = json!(value);
        sqlx::query("UPDATE accounts SET limits=$2 WHERE id=$1")
            .bind(&account)
            .bind(limits)
            .execute(&mut *tx)
            .await?;
    }
    let item: V = sqlx::query_scalar(
        "UPDATE applications AS a SET status=$2,result=$3,review=$4,reviewer=$5,reviewed=$6
        WHERE id=$1 RETURNING to_jsonb(a)",
    )
    .bind(uid)
    .bind(state)
    .bind(value)
    .bind(comment)
    .bind(&u.actor)
    .bind(now())
    .fetch_one(&mut *tx)
    .await?;
    audit_tx(
        &mut tx,
        &User { team, ..u.clone() },
        &format!("quota.{state}"),
        uid,
        &format!("{key} {current} → {value} · {comment}"),
        rid,
    )
    .await?;
    tx.commit().await?;
    Ok(item)
}
