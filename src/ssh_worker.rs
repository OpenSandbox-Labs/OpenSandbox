//! 管理员接入受信 Ubuntu 执行机。数据库串行化同一端点，SSH 隧道由宿主 systemd 托管。
use crate::{gateway::Call, model::*, store::*};
use serde_json::{Value as V, json};
use std::{
    net::{Ipv4Addr, TcpListener},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

pub async fn status(c: &Call, node: Option<&str>) -> Result<V> {
    c.user.root()?;
    // 容器只能查看任务，表单打开前告知前端，避免向容器发送 SSH 密码。
    if node.is_none() && c.q("capabilities") == "1" {
        return Ok(json!({"hostOnly":std::env::var_os("OPENSANDBOX_COMPOSE").is_some()}));
    }
    let rows:Vec<V>=sqlx::query_scalar(
        "SELECT jsonb_build_object('node',node,'pool',pool,'ip',host,'port',ssh_port,
        'status',CASE WHEN status='installing' AND updated<$2 THEN 'failed' ELSE status END,
        'message',CASE WHEN status='installing' AND updated<$2 THEN '安装超时，请重新接入' ELSE message END)
        FROM ssh_workers WHERE ($1::text IS NULL OR node=$1) ORDER BY updated DESC")
        .bind(node).bind(now()-1800.).fetch_all(&c.st.db).await?;
    if node.is_some() {
        return rows
            .into_iter()
            .next()
            .ok_or_else(|| Fault::bad("未找到节点接入记录"));
    }
    Ok(json!(rows))
}
pub async fn enroll(c: &Call, b: &V) -> Result<V> {
    c.user.root()?;
    if std::env::var_os("OPENSANDBOX_COMPOSE").is_some() {
        return Err(Fault::bad(
            "请在管控宿主机运行 sudo opensandbox-release worker-add IP USER [PORT [POOL]]，可在此查看进度",
        ));
    }
    start(c.st.clone(), &c.user, &c.rid, b).await
}

// 命令行代表持有本机 Worker 状态目录的宿主管理员，不向容器暴露 systemd 或 Docker。
pub async fn command(args: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(unsafe { libc::geteuid() } == 0, "需要宿主机 root 权限");
    anyhow::ensure!(
        (2..=4).contains(&args.len()),
        "worker-add IP USER [PORT [POOL]]"
    );
    let ssh = args
        .get(2)
        .map(|s| s.parse::<u16>())
        .transpose()?
        .unwrap_or(22);
    let mut password = String::new();
    std::io::stdin().read_line(&mut password)?;
    let body = json!({"ip":args[0],"username":args[1],"port":ssh,"pool":args.get(3),"password":password.trim_end_matches(['\r','\n'])});
    drop(password);
    let st = Store::connect(true).await?;
    let actor = User {
        role: "admin".into(),
        actor: "operator/admin/host-root".into(),
        ..Default::default()
    };
    let result = start(st.clone(), &actor, &id("req"), &body).await?;
    drop(body);
    println!("{result}");
    // 接入任务由当前进程托管，必须等待心跳与调度校验完成后才能返回成功。
    let node = result["node"].as_str().unwrap();
    let mut previous = String::new();
    loop {
        let (state, msg, updated): (String, String, f64) =
            sqlx::query_as("SELECT status,message,updated FROM ssh_workers WHERE node=$1")
                .bind(node)
                .fetch_one(&st.db)
                .await?;
        if msg != previous {
            eprintln!("{msg}");
            previous = msg;
        }
        if state == "ready" {
            println!(
                "{}",
                json!({"node":node,"pool":result["pool"],"status":"ready"})
            );
            return Ok(());
        }
        anyhow::ensure!(
            state == "installing" && updated > now() - 1800.,
            "接入失败或超时"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn start(st: Store, actor: &User, rid: &str, b: &V) -> Result<V> {
    if stateless_api() || std::env::var_os("OPENSANDBOX_WORKER_ROUTES").is_some() {
        return Err(Fault::bad("请在本机 gVisor 管理节点接入 SSH Worker"));
    }
    let ip = b["ip"]
        .as_str()
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .filter(|ip| {
            !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && ip.octets()[0] != 0
                && *ip != Ipv4Addr::new(100, 100, 100, 200)
        })
        .ok_or_else(|| Fault::bad("请输入可路由的 IPv4 地址"))?
        .to_string();
    let ssh = b
        .get("port")
        .map_or(Some(22), V::as_u64)
        .filter(|p| (1..=65535).contains(p))
        .ok_or_else(|| Fault::bad("SSH 端口无效"))? as i32;
    let user = label(b, "username", 32)?.to_owned();
    if user.starts_with('-')
        || !user
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || b"_-.".contains(&v))
    {
        return Err(Fault::bad("SSH 用户名无效"));
    }
    let password = b["password"]
        .as_str()
        .filter(|x| !x.is_empty() && x.len() <= 1024 && !x.contains(['\r', '\n', '\0']))
        .ok_or_else(|| Fault::bad("请填写 SSH 密码"))?
        .to_owned();
    let mut tx = st.db.begin().await?;
    let host = format!("{ip}:{ssh}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&host)
        .execute(&mut *tx)
        .await?;
    let old:Option<(String,String,i32,bool)>=sqlx::query_as("SELECT node,pool,port,status='ready' OR (status='installing' AND updated>$3) FROM ssh_workers WHERE host=$1 AND ssh_port=$2 FOR UPDATE")
      .bind(&ip).bind(ssh).bind(now()-1800.).fetch_optional(&mut *tx).await?;
    if matches!(old, Some((_, _, _, true))) {
        return Err(Fault::conflict("该 SSH 节点已纳管或正在安装"));
    }
    let mut pool = b["pool"].as_str().unwrap_or("").to_owned();
    if pool.is_empty() {
        if let Some((_, prior, ..)) = &old {
            pool = prior.clone()
        } else {
            pool = id("pool");
            sqlx::query(
                "INSERT INTO pools(id,name,kind,config,created) VALUES($1,$2,'gvisor','{}',$3)",
            )
            .bind(&pool)
            // 池名称对租户可见，SSH 地址仅限内部管理员查看。
            .bind(format!("gVisor · {}", pool))
            .bind(now())
            .execute(&mut *tx)
            .await?;
        }
    }
    if !safe_id(&pool)
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM pools WHERE id=$1 AND kind='gvisor')",
        )
        .bind(&pool)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(Fault::bad("请选择 gVisor 资源池"));
    }
    let (node, local) = if let Some((node, _, port, _)) = old {
        (node, port)
    } else {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|s| s.local_addr())
            .map_err(|_| Fault::busy())?
            .port();
        (id("ssh"), port as i32)
    };
    sqlx::query("INSERT INTO ssh_workers(node,host,ssh_port,pool,port,status,message,updated) VALUES($1,$2,$3,$4,$5,'installing','连接 SSH',$6) ON CONFLICT(node) DO UPDATE SET pool=excluded.pool,status='installing',message=excluded.message,updated=excluded.updated")
      .bind(&node).bind(&ip).bind(ssh).bind(&pool).bind(local).bind(now()).execute(&mut *tx).await?;
    audit_tx(
        &mut tx,
        actor,
        "worker.ssh",
        &node,
        &format!("{host} {pool}"),
        rid,
    )
    .await?;
    tx.commit().await?;
    let result = json!({"node":node,"pool":pool,"status":"installing"});
    tokio::spawn(async move {
        let mut cmd = Command::new("bash");
        cmd.arg("deploy/worker-ssh.sh").args([
            ip,
            ssh.to_string(),
            user,
            node.clone(),
            pool.clone(),
            local.to_string(),
            scope(),
            port("OPENSANDBOX_PG_PORT", 15432).to_string(),
            port("OPENSANDBOX_REDIS_PORT", 16379).to_string(),
        ]);
        let installed = timeout(
            Duration::from_secs(1700),
            install(&st, &node, cmd, password),
        )
        .await;
        let message = match installed {
            Ok(Ok(())) => {
                for _ in 0..60 {
                    if let Ok(Ok(r)) = timeout(Duration::from_secs(4), async {
                        st.http
                            .get(format!("{}/readyz", url(local as u16)))
                            .send()
                            .await?
                            .json::<V>()
                            .await
                    })
                    .await
                        && r["node"] == node
                        && r["pool"] == pool
                        && r["namespace"] == st.ns
                        && r["status"] == "ready"
                    {
                        // 只有注册的执行环境与调度器一致才可接入。隧道连通本身不代表能分配沙箱。
                        let health = sqlx::query_scalar::<_, V>(
                            "SELECT health FROM nodes WHERE id=$1 AND pool=$2 AND port=$3 AND heartbeat>$4",
                        )
                        .bind(&node)
                        .bind(&pool)
                        .bind(local)
                        .bind(now() - 15.)
                        .fetch_optional(&st.db)
                        .await;
                        if !matches!(health, Ok(Some(ref h)) if crate::placement::ready(h)) {
                            update(
                                &st,
                                &node,
                                "failed",
                                "节点运行环境与调度要求不匹配，请检查地域、架构和镜像",
                            )
                            .await;
                            return;
                        }
                        update(&st, &node, "ready", "节点已就绪").await;
                        let _ = crate::pools::check(&st, &pool).await;
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                "Worker 未就绪，请检查远端 opensandbox-worker 服务及 SSH 转发"
            }
            Ok(Err(reason)) => reason,
            Err(_) => "安装超时，请检查网络后重试",
        };
        update(&st, &node, "failed", message).await;
    });
    Ok(result)
}
async fn update(st: &Store, node: &str, status: &str, message: &str) {
    let _=sqlx::query("UPDATE ssh_workers SET status=$2,message=$3,updated=$4 WHERE node=$1 AND status='installing'").bind(node).bind(status).bind(message).bind(now()).execute(&st.db).await;
}
async fn install(
    st: &Store,
    node: &str,
    mut cmd: Command,
    password: String,
) -> std::result::Result<(), &'static str> {
    let fail = "无法启动安装程序，请检查宿主依赖";
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| fail)?;
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(password.as_bytes())
        .await
        .map_err(|_| fail)?;
    drop(input);
    drop(password);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut error = fail;
    // 仅回传固定阶段，禁止上游 SSH 或远端命令输出进入控制台。
    while let Ok(Some(line)) = lines.next_line().await {
        let (msg, reason) = match line.as_str() {
            "preflight" => (
                "检查本机运行包",
                "本机镜像或依赖不完整，请先运行 ./opensandbox build",
            ),
            "login" => ("验证 SSH 身份", "SSH 连接失败，请检查地址、密码和主机指纹"),
            "check" => (
                "检查系统与权限",
                "需要 Ubuntu 24.04 x86_64、root 或 sudo 权限及空闲安装目录",
            ),
            "copy" => ("传输 gVisor 和运行镜像", "传输失败，请检查连接和磁盘空间"),
            "tunnel" => (
                "建立专用隧道",
                "无法建立 SSH 隧道，请检查端口转发与密钥登录",
            ),
            "start" => (
                "启动并等待节点心跳",
                "远端安装或启动失败，请检查软件源和 systemd",
            ),
            _ => continue,
        };
        error = reason;
        update(st, node, "installing", msg).await;
    }
    if child.wait().await.is_ok_and(|r| r.success()) {
        Ok(())
    } else {
        Err(error)
    }
}
