use clap::Parser;
use opensandbox_client::{Client, Error, Result};
use serde_json::json;
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "opensandboxctl",
    version,
    about = "OpenSandbox 沙箱客户端。读取 OPENSANDBOX_URL 和 E2B_API_KEY，输出 JSON。"
)]
enum Command {
    /// 从镜像引用或 docker save 归档创建模板
    ImportImage {
        name: String,
        #[arg(required_unless_present = "archive", conflicts_with = "archive")]
        image: Option<String>,
        #[arg(long)]
        archive: Option<PathBuf>,
        /// JSON 规格、探针和预热参数。私有镜像使用 credentialID
        #[arg(long, default_value = "{}")]
        options: String,
        #[arg(long)]
        wait: bool,
    },
    /// 列出工作区导入任务和凭证名称
    Imports,
    /// 查询任务、重试、检查更新、停止自动更新或读取内存统计
    ImportJob {
        id: String,
        #[arg(long,value_parser=["retry","check","stop","memory"])]
        action: Option<String>,
    },
    /// 从标准输入读取单行密码，避免写入进程参数
    RegistryAdd {
        name: String,
        registry: String,
        username: String,
    },
    /// 删除镜像仓库凭证
    RegistryRemove { id: String },
    /// 创建沙箱，可用相同幂等键和参数找回结果
    Create {
        #[arg(long, default_value = "base")]
        template: String,
        #[arg(long, default_value_t = 300)]
        lease_secs: u64,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// 列出当前工作区运行中和已暂停的沙箱
    List {
        #[arg(long, default_value_t = 100)]
        limit: u16,
        #[arg(long)]
        next_token: Option<String>,
    },
    /// 查看详情，不唤醒
    Info { sid: String },
    /// 只读查看进程、资源和网络，每次采样输出一行 JSON
    Diagnostics {
        sid: String,
        /// 连续采样次数
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        count: u32,
        /// 两次采样之间的等待秒数
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=3600))]
        interval: u64,
    },
    /// 连接并执行程序，-- 后的内容按原始参数传递
    Exec {
        sid: String,
        #[arg(long, default_value_t = 30000, value_parser = clap::value_parser!(u64).range(1..=604800000))]
        timeout_ms: u64,
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// 连接并上传单个文件，最多 1 MiB
    Upload {
        sid: String,
        local: PathBuf,
        remote: String,
    },
    /// 连接并下载，不覆盖本地文件
    Download {
        sid: String,
        remote: String,
        local: PathBuf,
    },
    /// 从现在起重新设置租约秒数
    Renew { sid: String, seconds: u64 },
    /// 保存内存和工作盘并暂停
    Pause { sid: String },
    /// 连接沙箱，必要时恢复
    Connect { sid: String },
    /// 调整 CPU 核数、内存或工作盘，容量单位 MiB
    Resize {
        sid: String,
        #[arg(long)]
        cpu: Option<f64>,
        #[arg(long)]
        memory_mb: Option<u32>,
        #[arg(long)]
        disk_mb: Option<u32>,
    },
    /// 保存具名快照
    Snapshot { sid: String, name: String },
    /// 按快照 id 删除快照
    DeleteSnapshot { id: String },
    /// 释放沙箱
    Kill { sid: String },
}

async fn run(command: Command) -> Result<u8> {
    let c = Client::from_env()?;
    let mut exit = 0;
    let out = match command {
        Command::Imports => json!(c.imports().await?),
        Command::ImportJob { id, action } => json!(c.import_job(&id, action.as_deref()).await?),
        Command::RegistryAdd {
            name,
            registry,
            username,
        } => {
            let mut password = String::new();
            std::io::stdin()
                .read_line(&mut password)
                .map_err(|_| Error::local("io", "无法读取仓库密码"))?;
            json!(
                c.add_registry(
                    &name,
                    &registry,
                    &username,
                    password.trim_end_matches(['\r', '\n'])
                )
                .await?
            )
        }
        Command::RegistryRemove { id } => json!(c.remove_registry(&id).await?),
        Command::ImportImage {
            name,
            image,
            archive,
            options,
            wait,
        } => {
            let options = serde_json::from_str(&options)
                .map_err(|_| Error::local("input", "导入选项须为 JSON 对象"))?;
            let job = if let Some(path) = archive {
                // 和网关的归档上限对齐，即使输入不是普通文件也限制内存占用。
                const LIMIT: u64 = 256 * 1024 * 1024;
                let mut bytes = Vec::new();
                File::open(path)
                    .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
                    .map_err(|_| Error::local("io", "无法读取归档"))?;
                if bytes.len() as u64 > LIMIT {
                    return Err(Error::local("input", "归档不能超过 256 MiB"));
                }
                c.upload_image(&name, bytes, options).await?
            } else {
                c.import_image(&name, image.as_deref().unwrap_or_default(), options)
                    .await?
            };
            if wait {
                let id = job.data["id"]
                    .as_str()
                    .ok_or_else(|| Error::local("protocol", "未返回任务 ID"))?;
                json!(
                    c.wait_import(id, std::time::Duration::from_secs(900))
                        .await?
                )
            } else {
                json!(job)
            }
        }
        Command::Create {
            template,
            lease_secs,
            idempotency_key,
        } => json!(
            c.create(&template, lease_secs, idempotency_key.as_deref())
                .await?
        ),
        Command::List { limit, next_token } => json!(c.list(limit, next_token.as_deref()).await?),
        Command::Info { sid } => json!(c.info(&sid).await?),
        Command::Diagnostics {
            sid,
            count,
            interval,
        } => {
            for i in 0..count {
                if i > 0 {
                    tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                }
                println!("{}", json!(c.diagnostics(&sid).await?));
            }
            return Ok(0);
        }
        Command::Connect { sid } => json!(c.connect(&sid).await?),
        Command::Exec {
            sid,
            timeout_ms,
            argv,
        } => {
            let args = argv.iter().map(String::as_str).collect::<Vec<_>>();
            let result = c.connect(&sid).await?.data.exec(&args, timeout_ms).await?;
            exit = result.data["exitCode"].as_u64().unwrap() as u8;
            json!(result)
        }
        Command::Upload { sid, local, remote } => {
            let mut bytes = Vec::new();
            File::open(local)
                .and_then(|f| f.take((1 << 20) + 1).read_to_end(&mut bytes))
                .map_err(|_| Error::local("io", "无法读取本地文件"))?;
            if bytes.len() > 1 << 20 {
                return Err(Error::local("size", "单文件上限为 1 MiB"));
            }
            json!(c.connect(&sid).await?.data.upload(&remote, bytes).await?)
        }
        Command::Download { sid, remote, local } => {
            // 在同一目录写完再无覆盖地发布，出错时不留下半份下载或破坏已有文件。
            let reply = c
                .connect(&sid)
                .await?
                .data
                .download(&remote)
                .await?
                .map(|bytes| {
                    let parent = local
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(Path::new("."));
                    let mut tmp = tempfile::NamedTempFile::new_in(parent)
                        .map_err(|_| Error::local("io", "无法创建下载临时文件"))?;
                    tmp.write_all(&bytes)
                        .map_err(|_| Error::local("io", "无法写入下载文件"))?;
                    tmp.persist_noclobber(local)
                        .map_err(|_| Error::local("io", "目标文件已存在或不可写"))?;
                    Ok(json!({"bytes":bytes.len()}))
                })?;
            json!(reply)
        }
        Command::Renew { sid, seconds } => json!(c.renew(&sid, seconds).await?),
        Command::Pause { sid } => json!(c.pause(&sid).await?),
        Command::Resize {
            sid,
            cpu,
            memory_mb,
            disk_mb,
        } => json!(c.resize(&sid, cpu, memory_mb, disk_mb).await?),
        Command::Snapshot { sid, name } => json!(c.snapshot(&sid, &name).await?),
        Command::DeleteSnapshot { id } => json!(c.delete_snapshot(&id).await?),
        Command::Kill { sid } => json!(c.kill(&sid).await?),
    };
    println!("{out}");
    Ok(exit)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(Command::parse()).await {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(match e.reason.as_str() {
                "input" => 2,
                "timeout" => 124,
                _ => 1,
            })
        }
    }
}
