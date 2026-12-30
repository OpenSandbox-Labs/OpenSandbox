//! 控制面只保存受限上下文，独立进程领取。模板仍需通过原有的启动试跑。
use crate::{
    gateway::Call,
    model::*,
    store::{Store, audit_tx},
};
use serde_json::{Value as V, json};
use std::{env, fs, process::Stdio};

fn base() -> Option<String> {
    if env::var("OPENSANDBOX_ONLINE_BUILD").as_deref() != Ok("1") {
        return None;
    }
    let value = env::var("OPENSANDBOX_BUILD_BASE").ok()?;
    let (repo, hash) = value.split_once("@sha256:")?;
    (!repo.is_empty()
        && repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/:._-".contains(&c))
        && hash.len() == 64
        && hash.bytes().all(|c| c.is_ascii_hexdigit()))
    .then_some(value)
}

// 重新生成 Dockerfile，拒绝自定义前端、跨阶段引用、远程 ADD 和挂载选项。
fn validate(b: &V, base: &str) -> Result<String> {
    let files = b["files"]
        .as_object()
        .filter(|m| m.len() <= 64)
        .ok_or_else(|| Fault::bad("files 应为最多 64 个文本文件的对象"))?;
    for (p, v) in files {
        if p.len() > 180
            || p.split('/').count() > 8
            || p.split('/').any(|s| {
                s.is_empty()
                    || s.starts_with('.')
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            || !v.is_string()
        {
            return Err(Fault::bad("上下文只接受普通文本文件及相对路径"));
        }
    }
    let raw = b["dockerfile"]
        .as_str()
        .filter(|s| s.len() <= 16384)
        .ok_or_else(|| Fault::bad("Dockerfile 不得超过 16 KiB"))?;
    let mut lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
    let mut out = format!("FROM {base}");
    if lines.next() != Some(out.as_str()) {
        return Err(Fault::bad("FROM 必须使用指定基础镜像摘要"));
    }
    for line in lines {
        if line.ends_with('\\') || line.contains("<<") || line.chars().any(char::is_control) {
            return Err(Fault::bad("只支持单行指令"));
        }
        out.push('\n');
        if let Some(cmd) = line
            .strip_prefix("RUN ")
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('-'))
        {
            out.push_str("RUN --network=none ");
            out.push_str(cmd);
        } else if line == "COPY . /app/" || line == "WORKDIR /app" {
            out.push_str(line);
        } else {
            return Err(Fault::bad("仅支持 COPY . /app/、WORKDIR /app 和离线 RUN"));
        }
    }
    Ok(out)
}

pub async fn api(c: &Call) -> Result<V> {
    if !c.user.owner() {
        return Err(Fault::denied());
    }
    if c.method == "GET" {
        let jobs:Vec<V>=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'name',name,'status',status,'imageDigest',image,'createdAt',created) FROM template_jobs WHERE team=$1 ORDER BY created DESC LIMIT 50").bind(&c.user.team).fetch_all(&c.st.db).await?;
        return Ok(json!({"base":base(),"jobs":jobs}));
    }
    let base = base().ok_or_else(|| Fault::conflict("尚未启用隔离构建"))?;
    let b = c.body()?;
    let title = name(label(&b, "name", 48)?)?;
    validate(&b, &base)?;
    let uid = id("job");
    let mut tx = c.st.db.begin().await?;
    // 同一工作区串行受理并限制每日构建，失败任务也计入预算。
    sqlx::query("SELECT id FROM teams WHERE id=$1 FOR UPDATE")
        .bind(&c.user.team)
        .execute(&mut *tx)
        .await?;
    let busy:bool=sqlx::query_scalar("SELECT count(*)>=10 OR count(*) FILTER(WHERE status IN ('queued','building'))>=2 FROM template_jobs WHERE team=$1 AND created>$2").bind(&c.user.team).bind(now()-86400.).fetch_one(&mut *tx).await?;
    if busy {
        return Err(Fault::conflict(
            "每个工作区最多同时排队 2 个任务，24 小时内最多 10 次",
        ));
    }
    sqlx::query("INSERT INTO template_jobs(id,team,name,status,created,payload) VALUES($1,$2,$3,'queued',$4,$5)").bind(&uid).bind(&c.user.team).bind(title).bind(now()).bind(json!({"dockerfile":b["dockerfile"],"files":b["files"]})).execute(&mut *tx).await?;
    audit_tx(&mut tx, &c.user, "template.enqueue", &uid, title, &c.rid).await?;
    tx.commit().await?;
    Ok(json!({"id":uid,"status":"queued"}))
}

async fn execute(
    st: &Store,
    input: &V,
    base: &str,
    uid: &str,
    team: &str,
) -> anyhow::Result<String> {
    let dockerfile =
        validate(input, base).map_err(|_| anyhow::anyhow!("基础镜像或构建输入已变更"))?;
    let dir = tempfile::tempdir()?;
    let context = dir.path().join("context");
    fs::create_dir(&context)?;
    // 从空目录写入普通文件，不解压上传归档；Dockerfile 单独传给前端。
    for (relative, data) in input["files"].as_object().unwrap() {
        let path = context.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, data.as_str().unwrap())?;
    }
    fs::write(dir.path().join("Dockerfile"), dockerfile)?;
    let out = tokio::process::Command::new("timeout")
        .args(["-k", "10", "900", "bash", "deploy/template-online.sh"])
        .arg(dir.path())
        .arg(uid)
        .arg(env::current_exe()?)
        // 授权域取自领取任务时的数据库记录，禁止从 Dockerfile 或请求体指定。
        .env(
            "OPENSANDBOX_PRIVATE_SCOPE",
            crate::distribution::scope(team),
        )
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    anyhow::ensure!(out.status.success(), "构建或验签失败");
    // 构建工具可能输出进度，只解析导入器最后写出的 JSON 结果。
    let result: V = serde_json::from_slice(
        out.stdout
            .rsplit(|b| *b == b'\n')
            .find(|line| !line.is_empty())
            .unwrap_or_default(),
    )?;
    anyhow::ensure!(
        result["name"] == uid && result["mount"] == "/",
        "导入结果不属于当前任务"
    );
    let image = result["image"].as_str().unwrap_or_default();
    anyhow::ensure!(
        image.len() == 64 && image.bytes().all(|c| c.is_ascii_hexdigit()),
        "无效镜像摘要"
    );
    // 等待心跳确认本工作区的签名视图，其他工作区的同摘要镜像不能作为调度依据。
    if !super::image::remote() {
        let private = format!("{}/{}", crate::distribution::scope(team), image);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let available:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM nodes n JOIN pools p ON n.pool=p.id
                JOIN template_jobs j ON j.id=$1 JOIN teams t ON t.id=j.team
                WHERE n.heartbeat>$2 AND n.mode='ready' AND p.mode='ready'
                AND (p.accounts='[]'::jsonb OR p.accounts ? t.account) AND (n.health#>'{placement,privateImages}') ? $3)")
                .bind(uid).bind(now()-15.).bind(&private).fetch_one(&st.db).await?;
            if available {
                break;
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "没有执行节点上报新镜像"
            );
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    Ok(image.to_owned())
}

pub async fn worker() -> anyhow::Result<()> {
    let base = base().ok_or_else(|| anyhow::anyhow!("请显式启用本机隔离构建并固定基础镜像摘要"))?;
    anyhow::ensure!(unsafe { libc::geteuid() } == 0, "仅允许运维启动");
    anyhow::ensure!(
        crate::distribution::publisher(),
        "在线构建需要配置签名私钥的发布机"
    );
    let st = Store::connect(false).await?;
    loop {
        // 崩溃后不重放结果未知的构建，领取时立即清除数据库中的上下文。
        sqlx::query("UPDATE template_jobs SET status='failed',payload=NULL WHERE (status='building' AND started<$1) OR (status='queued' AND created<$2)").bind(now()-960.).bind(now()-86400.).execute(&st.db).await?;
        let job:Option<(String,V,String)>=sqlx::query_as("WITH next AS (SELECT j.id,j.payload FROM template_jobs j JOIN teams t ON t.id=j.team JOIN accounts a ON a.id=t.account WHERE j.status='queued' AND t.enabled AND a.enabled AND NOT a.blocked ORDER BY j.created LIMIT 1 FOR UPDATE OF j SKIP LOCKED) UPDATE template_jobs j SET status='building',started=$1,payload=NULL FROM next WHERE j.id=next.id RETURNING j.id,next.payload,j.team").bind(now()).fetch_optional(&st.db).await?;
        if let Some((uid, input, team)) = job {
            let image = execute(&st, &input, &base, &uid, &team).await.ok();
            sqlx::query("UPDATE template_jobs SET status=CASE WHEN $2::text IS NULL THEN 'failed' ELSE 'ready' END,image=$2 WHERE id=$1 AND status='building'").bind(uid).bind(image).execute(&st.db).await?;
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    }
}
