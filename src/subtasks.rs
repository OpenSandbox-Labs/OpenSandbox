//! 受限子任务。只交接显式列出的文件，不复用父实例的快照、配置或执行身份。
use crate::{
    auth, catalog, e2b,
    gateway::Call,
    model::*,
    scheduler::{self, Created},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;
use serde_json::{Value as V, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Task {
    argv: Vec<String>,
    request_id: Option<String>,
    limits: Option<V>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    read_only_inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    cancel: String,
}

pub fn is_cancel(c: &Call) -> bool {
    // 满载时只为精确的取消请求保留通道，混入启动参数不得绕开并发计费。
    serde_json::from_slice::<Cancel>(&c.raw).is_ok()
}

fn request_key(c: &Call, request: &str) -> Result<String> {
    if !safe_id(request) {
        return Err(Fault::bad(
            "子任务请求号仅限 1 到 80 位字母、数字、连字符和下划线",
        ));
    }
    // 关联键绑定父实例、工作区、调用凭据与授权版本，不能凭同名请求取消兄弟或别人的任务。
    let owner = auth::token(&c.st, &c.user, &c.sid, "subtask");
    Ok(format!("subtask:{owner}:{request}"))
}

async fn cancel(c: &Call, request: &str) -> Result<V> {
    // 复用创建幂等约束和持久撤销标记。删除开始后不接受新取消，防止结果已交付却声称取消成功。
    let (child, task): (String, String) = sqlx::query_as(
        "UPDATE sessions SET cancel_requested=true WHERE team=$1 AND idem=$2
         AND state IN ('starting','running') AND doc->'cfg'->>'exclusive' LIKE 'subtask:%'
         AND doc->'cfg'->'meta'->>'parent'=$3 RETURNING id,doc->'cfg'->'meta'->>'task'",
    )
    .bind(&c.user.team)
    .bind(digest(request_key(c, request)?))
    .bind(&c.sid)
    .fetch_one(&c.st.db)
    .await?;
    Ok(json!({"requestId":request,"taskId":task,"childId":child,"cancelRequested":true}))
}

fn limits(request: Option<&V>) -> Result<Shape> {
    let defaults = Shape {
        cpu: 0.5,
        memory: 256,
        disk: 32,
    };
    let Some(v) = request else {
        return Ok(defaults);
    };
    if !v.as_object().is_some_and(|m| {
        m.keys()
            .all(|k| matches!(k.as_str(), "cpuCount" | "memoryMB" | "diskSizeMB"))
    }) {
        return Err(Fault::bad("子任务仅能调整 CPU、内存和工作盘"));
    }
    let shape = defaults.patch(v)?;
    if shape.cpu > 1. || shape.memory > 512 || shape.disk > 64 {
        return Err(Fault::bad(
            "临时任务上限为 1 核、512 MiB 内存和 64 MiB 工作盘",
        ));
    }
    Ok(shape)
}

fn paths(list: &[String]) -> Result<()> {
    if list.len() > 8 {
        return Err(Fault::bad("输入和产物各限 8 个文件"));
    }
    for (i, path) in list.iter().enumerate() {
        // 仅接受工作目录内的规范相对路径，避免绝对路径落到挂载卷，或别名绕过白名单。
        if path.len() > 512
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || path.split('/').count() > 60
            || path
                .split('/')
                .any(|p| matches!(p, "" | "." | "..") || p.len() > 255)
            || list[..i].contains(path)
        {
            return Err(Fault::bad("请列出不重复的工作区相对文件路径"));
        }
    }
    Ok(())
}

fn bytes(value: &V) -> Result<Vec<u8>> {
    value
        .as_str()
        .and_then(|s| B64.decode(s).ok())
        .ok_or_else(|| Fault::worker("客体数据格式异常"))
}

pub(crate) fn input_mount(bundle: &Path) -> Result<V> {
    // 用户可对自己拥有的文件重新 chmod。输入由执行端持有，客体只能看到独立只读挂载。
    let root = bundle.join("subtask-inputs");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    Ok(
        json!({"type":"bind","source":root,"destination":"/mnt/inputs",
        "options":["rbind","ro","nodev","nosuid","noexec"]}),
    )
}

pub(crate) fn install_inputs(bundle: &Path, body: &V) -> Result<V> {
    let root = bundle.join("subtask-inputs");
    let meta = fs::symlink_metadata(&root)?;
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(Fault::denied());
    }
    let files = body["files"].as_object().ok_or_else(Fault::denied)?;
    // 接收侧再次校验。根目录仅服务端可写，控制标志放在只读树外，杜绝二次注入。
    paths(&files.keys().cloned().collect::<Vec<_>>())?;
    fs::File::create_new(bundle.join("inputs-once"))?;
    let mut total = 0;
    for (name, data) in files {
        let data = bytes(data)?;
        total += data.len();
        if total > MIB as usize {
            return Err(Fault::denied());
        }
        let mut dest = root.clone();
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            dest.push(part);
            if parts.peek().is_some() {
                fs::create_dir_all(&dest)?;
                fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))?;
            }
        }
        let mut file = fs::File::create_new(&dest)?;
        file.write_all(&data)?;
        file.set_permissions(fs::Permissions::from_mode(0o444))?;
    }
    Ok(json!({"installed":files.len()}))
}

async fn guest(c: &Call, sid: &str, mut body: V) -> Result<V> {
    // 父实例中途暂停时不因交接文件唤醒它。路径解析和拒绝符号链接均由 Guest 执行。
    body["_runningOnly"] = json!(true);
    c.job(sid, "call", body).route(&c.st).await
}

struct File {
    path: String,
    data: Vec<u8>,
}

async fn read(c: &Call, sid: &str, list: &[String]) -> Result<Vec<File>> {
    let mut total = 0;
    let mut files = Vec::new();
    for path in list {
        let reply = guest(c, sid, json!({"op":"read","path":path})).await?;
        let data = bytes(&reply["data"])?;
        total += data.len();
        if total > MIB as usize {
            return Err(Fault::new(
                413,
                "transfer_limit",
                "单向交接总量不得超过 1 MiB",
            ));
        }
        files.push(File {
            path: path.clone(),
            data,
        });
    }
    Ok(files)
}

async fn write(c: &Call, sid: &str, prefix: &str, files: &[File]) -> Result<()> {
    for file in files {
        // 空版本只允许新建。传输裸字节，不复制可执行位、链接或其他文件元数据。
        guest(
            c,
            sid,
            json!({"op":"write","path":format!("{prefix}{}",file.path),
            "data":B64.encode(&file.data),"version":""}),
        )
        .await?;
    }
    Ok(())
}

async fn publish(c: &Call, generation: u64, task: &str, files: &[File]) -> Result<Vec<V>> {
    if files.is_empty() {
        return Ok(vec![]);
    }
    // 整批校验后再交付，目录改名不覆盖已有路径。失败只清理由本次调用新建的暂存目录。
    let parent = &c.sid;
    let stage = format!("subtasks/.{task}");
    let dest = format!("subtasks/{task}");
    guest(c, parent, json!({"op":"MakeDir","path":stage})).await?;
    let result = async {
        write(c, parent, &format!("{stage}/"), files).await?;
        // 大文件逐个交接可能跨越暂停或撤权，正式发布前再验证原代次和调用权限。
        parent_live(c, generation).await?;
        guest(c, parent, json!({"op":"Move","path":stage,"newPath":dest})).await
    }
    .await;
    if let Err(err) = result {
        let _ = guest(c, parent, json!({"op":"Remove","path":stage})).await;
        return Err(err);
    }
    Ok(files
        .iter()
        .map(|f| {
            json!({
                "path":f.path,"parentPath":format!("{dest}/{}",f.path),
                "size":f.data.len(),"sha256":digest(&f.data)
            })
        })
        .collect())
}

async fn parent_live(c: &Call, generation: u64) -> Result<()> {
    let s = c.st.get(&c.user.team, &c.sid).await?;
    if s.state != "running" || s.light_sleep || s.generation != generation || s.deadline <= now() {
        return Err(Fault::conflict(
            "父实例已停止或运行代次已改变，子任务不再交付",
        ));
    }
    // 新连接、轮换后的密钥和重新邀请的成员都不能接管旧任务。
    let proof = auth::token(&c.st, &c.user, &c.sid, "subtask");
    auth::verify(&c.st, &c.user.team, &c.sid, &proof, "subtask", c.ip)
        .await
        .map_err(|_| Fault::denied())?
        .check_instance(&s)
}

async fn cancelled(c: &Call, child: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT cancel_requested FROM sessions WHERE id=$1 AND team=$2")
            .bind(child)
            .bind(&c.user.team)
            .fetch_one(&c.st.db)
            .await?,
    )
}

async fn check(c: &Call, child: &str, generation: u64) -> Result<()> {
    parent_live(c, generation).await?;
    if cancelled(c, child).await? {
        return Err(Fault::conflict("任务已取消"));
    }
    Ok(())
}

async fn execute(c: &Call, child: &str, generation: u64, mut command: V) -> Result<V> {
    // 使用已有进程注册和有界日志。不能把整条长命令放在实例锁内，否则取消只能等它自然退出。
    command["limitExecution"] = json!(true);
    let process = guest(c, child, command).await?;
    let poll = c.job(child, "observe", json!({"op":"logs","pid":process["pid"]}));
    loop {
        check(c, child, generation).await?;
        let mut reply = poll.route(&c.st).await?;
        // 保持原同步调用的每路 64 KiB 上限，不能因为换成可取消执行就放宽输出预算。
        if reply["truncated"] == true
            || ["nextStdout", "nextStderr"]
                .iter()
                .any(|key| reply[*key].as_u64().is_some_and(|v| v > 65536))
        {
            // 日志缓冲区已丢失开头时不能把尾段误作原输出的前缀。
            let mut prefix = if reply["truncated"] == true {
                vec![]
            } else {
                bytes(&reply["stdout"])?
            };
            prefix.truncate(65536);
            return Ok(
                json!({"exitCode":125,"exitCause":"output_limit","truncated":true,
                "stdout":B64.encode(prefix),"stderr":B64.encode("output limit exceeded")}),
            );
        }
        if reply["running"] == false {
            if reply["exitCause"] == "timeout" {
                reply["stderr"] = json!(B64.encode("deadline exceeded"));
            }
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn run(c: &Call, parent: &str) -> Result<V> {
    let u = &c.user;
    if c.sid != parent || !matches!(u.role.as_str(), "tenant" | "api") {
        return Err(Fault::denied());
    }
    if let Ok(control) = serde_json::from_slice::<Cancel>(&c.raw) {
        return cancel(c, &control.cancel).await;
    }
    let task: Task = serde_json::from_slice(&c.raw)?;
    let key = task
        .request_id
        .as_deref()
        .map(|id| request_key(c, id))
        .transpose()?;
    let shape = limits(task.limits.as_ref())?;
    let names = [task.inputs.as_slice(), task.read_only_inputs.as_slice()].concat();
    paths(&names)?;
    paths(&task.outputs)?;
    let seconds = task.timeout_seconds.unwrap_or(15);
    if !(1..=30).contains(&seconds) {
        return Err(Fault::bad("执行超时范围为 1 到 30 秒"));
    }
    let (cmd, args) = task
        .argv
        .split_first()
        .ok_or_else(|| Fault::bad("请提供 argv"))?;
    let command = e2b::command(&json!({"cmd":cmd,"args":args}), false, seconds as f64)?;
    let generation = c.st.get(&u.team, parent).await?.generation;
    if names.is_empty() {
        // 无输入时也要在 Worker 实例锁内核实父沙箱可用。只读探测不能唤醒休眠实例或续租。
        c.job(parent, "observe", json!({"op":"busy"}))
            .route(&c.st)
            .await?;
    }
    let inputs = read(c, parent, &names).await?;
    let (copies, protected) = inputs.split_at(task.inputs.len());
    parent_live(c, generation).await?;
    let task_id = id("task");
    // 固定空白模板，仅复用账户、租户和配额。绝对寿命包含冷启动余量，API 异常退出也会到期销毁。
    // 180 秒冷启不占命令时限。交接另留 25 秒，最长寿命 235 秒，低于网关并发租约。
    let lease = seconds + 25;
    let spec = json!({"templateID":"base","cpuCount":shape.cpu,"memoryMB":shape.memory,"diskSizeMB":shape.disk,
        "autoPause":false,"autoResume":false,"timeout":lease,"maxLifetimeSeconds":lease+180,
        "metadata":{"parent":parent,"task":task_id}});
    let mut cfg = catalog::resolve(&c.st, u, &spec).await?;
    // 使用不可登录的独占主体，防止同租户客户端在任务中途连接子实例、写入未授权文件或续期。
    cfg.exclusive = format!("subtask:{task_id}");
    if !protected.is_empty() {
        cfg.meta.insert("readOnlyInputs".into(), "true".into());
    }
    let allocated = scheduler::allocate(&c.st, u, cfg, key.as_deref(), &spec, &c.rid).await?;
    let child = match &allocated {
        Created::New(s, _) => s.id.clone(),
        Created::Retry(_) => return Err(Fault::conflict("请勿重复提交子任务请求号")),
    };

    // 分配成功即掌握子实例 ID。启动、传输、命令失败均走同一删除流程，绝不重试用户命令。
    let outcome = async {
        catalog::finish(&c.st, u, allocated, &c.rid).await?;
        check(c, &child, generation).await?;
        write(c, &child, "", copies).await?;
        if !protected.is_empty() {
            let files: serde_json::Map<_, _> = protected
                .iter()
                .map(|f| (f.path.clone(), json!(B64.encode(&f.data))))
                .collect();
            let receipt = guest(c, &child, json!({"op":"_subtaskInputs","files":files})).await?;
            if receipt["installed"] != protected.len() {
                return Err(Fault::worker("只读输入未完整就绪"));
            }
        }
        check(c, &child, generation).await?;
        let reply = execute(c, &child, generation, command).await?;
        let files = if reply["exitCause"] == "exit" && reply["exitCode"] == 0 {
            read(c, &child, &task.outputs).await?
        } else {
            vec![]
        };
        Ok::<_, Fault>((reply, files))
    }
    .await;
    if let Err(err) = c.job(&child, "delete", V::Null).route(&c.st).await {
        // 启动失败或租期已到时 Worker 可能已清理。只有持久记录也已消失才算回收完成。
        if !matches!(c.st.get(&u.team, &child).await, Err(e) if e.code == 404) {
            return Err(err);
        }
    }
    // 删除完成后取消状态不再变化。只有仍持有父权限和原代次的调用者才能看到输出或发布产物。
    parent_live(c, generation).await?;
    if cancelled(c, &child).await? {
        return Ok(
            json!({"taskId":task_id,"childId":child,"requestId":task.request_id,
            "limits":shape,"status":"cancelled","exitCode":null,"exitCause":"cancelled",
            "stdout":"","stderr":"","truncated":false,"artifacts":[],"reclaimed":true}),
        );
    }
    let (reply, files) = outcome?;
    let status = match reply["exitCause"].as_str() {
        Some("timeout") => "timeout",
        Some("output_limit") => "output_limit",
        Some("exit") if reply["exitCode"] == 0 => "succeeded",
        _ => "failed",
    };
    let stdout = bytes(&reply["stdout"])?;
    let stderr = bytes(&reply["stderr"])?;
    let artifacts = publish(c, generation, &task_id, &files).await?;
    Ok(
        json!({"taskId":task_id,"childId":child,"requestId":task.request_id,"limits":shape,
        "status":status,"exitCode":reply["exitCode"],
        "exitCause":reply["exitCause"],"truncated":reply["truncated"],
        "stdout":String::from_utf8_lossy(&stdout),"stderr":String::from_utf8_lossy(&stderr),
        "artifacts":artifacts,"reclaimed":true}),
    )
}
