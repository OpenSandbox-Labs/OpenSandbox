//! 本模块只在执行节点中使用。禁止将用户命令、模板参数或文件名拼接成宿主 Shell。
use crate::{
    checkpoint::Checkpoint,
    disk,
    model::*,
    store::{home, node_id, run_root},
};
use serde_json::{Value as V, json};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;
mod first;
mod freezer;
mod prefetch;
mod seed;
mod transparent;

// 只有平台校验过的只读应用制品可以保留目录项，工作盘、热挂载和用户卷必须及时释放句柄。
fn bind_cache(mount: &V, assets: bool) -> &'static str {
    if assets
        && matches!(mount["destination"].as_str(), Some("/app" | "/deps"))
        && mount["options"]
            .as_array()
            .is_some_and(|opts| opts.iter().any(|v| v == "ro") && !opts.iter().any(|v| v == "rw"))
    {
        "dcache=64"
    } else {
        "dcache=0"
    }
}

#[test]
fn only_immutable_template_binds_keep_entries() {
    let mut m = json!({"destination":"/app","options":["rbind","ro"]});
    assert_eq!(bind_cache(&m, false), "dcache=0");
    assert_eq!(bind_cache(&m, true), "dcache=64");
    m["destination"] = json!("/deps");
    assert_eq!(bind_cache(&m, true), "dcache=64");
    m["options"] = json!(["rbind", "rw"]);
    assert_eq!(bind_cache(&m, true), "dcache=0");
    m["destination"] = json!("/mnt/live");
    m["options"] = json!(["rbind", "ro"]);
    assert_eq!(bind_cache(&m, true), "dcache=0");
}

// 首次动态启用时给新命令传递与启动时相同的代理参数。
pub(crate) const PROXY_ENV: [&str; 13] = [
    "OPENSANDBOX_OUTBOUND=1",
    "http_proxy=http://127.0.0.1:18761",
    "https_proxy=http://127.0.0.1:18761",
    "HTTP_PROXY=http://127.0.0.1:18761",
    "HTTPS_PROXY=http://127.0.0.1:18761",
    "NO_PROXY=localhost,127.0.0.1",
    "no_proxy=localhost,127.0.0.1",
    "CURL_CA_BUNDLE=/tmp/opensandbox-outbound.crt",
    "SSL_CERT_FILE=/tmp/opensandbox-outbound.crt",
    "REQUESTS_CA_BUNDLE=/tmp/opensandbox-outbound.crt",
    "GIT_SSL_CAINFO=/tmp/opensandbox-outbound.crt",
    "NODE_EXTRA_CA_CERTS=/tmp/opensandbox-outbound.crt",
    "NODE_USE_ENV_PROXY=1",
];
const HOME: &str = "/home/user";
const MAX_REPLY: u64 = 2 * 1024 * 1024;

// runsc 可能对 stdio 执行 fchown。只传本次分配的匿名管道或密封内存文件，不能传宿主设备和服务日志。
fn memfd(data: &[u8]) -> Result<File> {
    let fd = unsafe {
        libc::memfd_create(
            c"opensandbox".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut f = unsafe { File::from_raw_fd(fd) };
    f.write_all(data)?;
    if unsafe {
        libc::fcntl(
            fd,
            libc::F_ADD_SEALS,
            libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(f)
}
#[derive(Clone)]
pub struct Engine {
    channels: first::Channels,
    freezer: freezer::Freezer,
    pub root: PathBuf,
    pub(crate) volumes: PathBuf,
    cache: PathBuf,
    pub image: String,
    pub image_bytes: u64,
}
impl Engine {
    pub fn new() -> Result<Self> {
        Self::for_node(&node_id())
    }
    pub(crate) fn for_node(node: &str) -> Result<Self> {
        if !safe_id(node) {
            return Err(Fault::bad("执行节点标识无效"));
        }
        let root = run_root().join("worker").join(node);
        let cache = home().join(".cache");
        // 仅将持久卷置于预挂载的 JuiceFS。卷租约仍归原逻辑节点，替换 Worker 时须沿用节点 ID。
        let volumes = if let Some(path) = std::env::var_os("OPENSANDBOX_JUICEFS_ROOT") {
            let mount = PathBuf::from(path);
            let namespace = crate::store::scope();
            if !mount.is_absolute()
                || !safe_id(&namespace)
                || !fs::read_to_string("/proc/self/mountinfo")?
                    .lines()
                    .any(|line| {
                        line.split_whitespace().nth(4) == mount.to_str()
                            && line.contains(" - fuse.juicefs ")
                    })
            {
                return Err(Fault::worker("JuiceFS 未挂载，拒绝使用空目录"));
            }
            if root.join("volumes").is_dir() && fs::read_dir(root.join("volumes"))?.next().is_some()
            {
                return Err(Fault::worker("请先迁移本地卷至 JuiceFS"));
            }
            mount.join(namespace).join(node).join("volumes")
        } else {
            root.join("volumes")
        };
        let marker = root.join("juicefs-root");
        if marker.try_exists()?
            && serde_json::from_slice::<PathBuf>(&fs::read(&marker)?)? != volumes
        {
            return Err(Fault::worker(
                "持久卷挂载路径发生变化，请先核对原 JuiceFS 数据",
            ));
        }
        fs::create_dir_all(&volumes)?;
        if volumes != root.join("volumes") && !marker.try_exists()? {
            fs::create_dir_all(&root)?;
            disk::atomic(&marker, &json!(volumes))?;
        }
        for p in ["runsc", "snapshots"] {
            fs::create_dir_all(root.join(p))?
        }
        let image = fs::read_to_string(cache.join("image"))?.trim().to_owned();
        let mounted_size = crate::distribution::mounted_size(&image)
            .map_err(|_| Fault::worker("基础镜像签名不可用"))?;
        if !safe_id(&image)
            || (mounted_size.is_none() && !cache.join("images").join(&image).is_dir())
        {
            return Err(Fault::worker("镜像未初始化"));
        }
        let image_bytes = mounted_size.unwrap_or_else(|| {
            walkdir::WalkDir::new(cache.join("images").join(&image))
                .into_iter()
                .flatten()
                .filter_map(|v| v.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        });
        Ok(Self {
            root,
            volumes,
            cache,
            image,
            image_bytes,
            channels: Default::default(),
            freezer: None,
        })
    }
    pub fn bundle(&self, sid: &str) -> PathBuf {
        self.root.join(sid)
    }
    pub fn work(&self, sid: &str) -> PathBuf {
        self.bundle(sid).join("work")
    }
    pub fn snapshot(&self, sid: &str) -> PathBuf {
        self.bundle(sid).join("snapshot")
    }
    pub fn named(&self, id: &str) -> PathBuf {
        self.root.join("snapshots").join(id)
    }
    pub fn volume(&self, id: &str) -> PathBuf {
        self.volumes.join(id)
    }
    pub fn runtime_available(&self) -> bool {
        use std::os::unix::fs::PermissionsExt;
        self.cache
            .join("runsc")
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    fn cmd(&self, transparent: bool) -> Command {
        let mut cmd = Command::new(self.cache.join("runsc"));
        cmd.env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("TMPDIR", &self.cache)
            .arg(format!("--root={}", self.root.join("runsc").display()))
            .args([
                "--platform=systrap",
                if transparent {
                    "--network=sandbox"
                } else {
                    "--network=none"
                },
                "--gofer-network-namespace=new",
                "--directfs=false",
                "--overlay2=none",
            ]);
        #[cfg(test)]
        if std::env::var_os("OPENSANDBOX_TRACE_RUNSC").is_some() {
            cmd.arg("--debug")
                .arg(format!("--debug-log={}/", self.root.display()));
        }
        cmd
    }
    fn invoke(&self, args: &[&str], data: &[u8], timeout: u64, detach: bool) -> Result<Vec<u8>> {
        self.invoke_net(args, data, timeout, detach, false)
    }
    fn invoke_net(
        &self,
        args: &[&str],
        data: &[u8],
        timeout: u64,
        detach: bool,
        transparent: bool,
    ) -> Result<Vec<u8>> {
        let mut cmd = self.cmd(transparent);
        let sid = *args.last().unwrap();
        let channel = detach && self.bundle(sid).join("channel-v1").is_file();
        // 旧镜像的检查点必须原样恢复挂载选项，继续使用整实例禁用缓存的配置。
        if detach && !channel {
            cmd.arg("--dcache=0");
        }
        cmd.args(args).stderr(memfd(&[])?);
        let attach = channel && data.is_empty() && self.can_attach();
        if attach {
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        } else {
            let src = memfd(data)?;
            cmd.stdin(File::open(format!("/proc/self/fd/{}", src.as_raw_fd()))?);
            if detach {
                cmd.stdout(memfd(&[])?);
            } else {
                cmd.stdout(Stdio::piped());
            }
        }
        // 运行时可能在心跳后消失。只能启动指定的 runsc，绝不把客体命令交给宿主执行。
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => {
                Fault::isolation()
            }
            _ => e.into(),
        })?;
        let pipes = attach.then(|| first::Channel::take(&mut child)).flatten();
        let result = Self::finish(child, args[0], timeout)?;
        if let Some(channel) = pipes {
            self.attach(sid, channel);
        }
        Ok(result)
    }
    fn finish(mut child: std::process::Child, op: &str, timeout: u64) -> Result<Vec<u8>> {
        // 输出流在宿主侧再做硬限制，不能把客体内的限流当作可信边界。
        let reader = child.stdout.take().map(|out| {
            thread::spawn(move || {
                let mut result = Vec::new();
                out.take(MAX_REPLY + 1)
                    .read_to_end(&mut result)
                    .map(|_| result)
            })
        });
        let Some(status) = child.wait_timeout(Duration::from_secs(timeout))? else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Fault::new(504, "deadline", "运行时通信超时"));
        };
        let output = if let Some(r) = reader {
            r.join().map_err(|_| Fault::worker("读取回包失败"))??
        } else {
            vec![]
        };
        if !status.success() {
            tracing::warn!(op,exit=?status.code(),"runsc rejected operation");
            return Err(Fault::worker(format!("gVisor {op} 执行失败")));
        }
        if output.len() as u64 > MAX_REPLY {
            return Err(Fault::worker("客体回包超过上限"));
        }
        Ok(output)
    }
    pub fn live(&self) -> Result<Vec<String>> {
        let bytes = self.invoke(&["list", "--format=json"], &[], 10, false)?;
        let list: Option<Vec<V>> = serde_json::from_slice(&bytes)?;
        Ok(list
            .unwrap_or_default()
            .into_iter()
            .filter(|v| v["status"] == "running" || v["status"] == "paused")
            .filter_map(|v| v["id"].as_str().map(String::from))
            .filter(|s| s.starts_with("rl-") && safe_id(s))
            .collect())
    }
    pub fn rpc(&self, sid: &str, body: &V) -> Result<V> {
        if body["op"] == "_subtaskInputs" {
            return crate::subtasks::install_inputs(&self.bundle(sid), body);
        }
        let timeout = body["seconds"].as_f64().unwrap_or(4.).clamp(1., 60.).ceil() as u64 + 4;
        // 仅浏览器 RPC 使用独立的沙箱 UID。普通命令和解释器不能伪造接管请求或读取临时资料。
        let client = self.bundle(sid).join("client.json");
        let browser = self.bundle(sid).join("browser.json");
        let process;
        let args = if body["op"] == "browser" || browser.try_exists()? || client.try_exists()? {
            let path = if body["op"] == "browser" {
                browser
            } else {
                client
            };
            process = format!("--process={}", path.display());
            vec!["exec", &process, sid]
        } else {
            vec![
                "exec",
                "--user=1000:1000",
                "--cwd=/home/user",
                sid,
                "/bin/opensandbox-guest",
            ]
        };
        let data = serde_json::to_vec(body)?;
        let prepared = if args.len() == 5
            && matches!(
                body["op"].as_str(),
                Some(
                    "ping"
                        | "spawn"
                        | "command"
                        | "logs"
                        | "busy"
                        | "processes"
                        | "code"
                        | "code_poll"
                        | "read"
                        | "write"
                )
            ) {
            // Worker 退出后，客体端读取线程可能已随管道 EOF 结束，后续快照也会保留该状态。
            // 给只读探活单独限时，留出就绪窗口经 exec 再探测。业务请求仍按原期限且绝不重放。
            let channel_timeout = if body["op"] == "ping" { 1 } else { timeout };
            self.channel_rpc(sid, &data, channel_timeout)
        } else {
            None
        };
        let reply = prepared.unwrap_or_else(|| self.invoke(&args, &data, timeout, false))?;
        let v: V = serde_json::from_slice(&reply).map_err(|_| Fault::worker("无法解码客体回包"))?;
        if !v.is_object() {
            return Err(Fault::worker("无效的客体回包"));
        }
        Ok(v)
    }
    // network=none 下 runsc 的内置 port-forward 不可用。通过 exec 的匿名管道访问客体回环，
    // 无需改变网络隔离，执行身份与其他 Guest 操作一致。
    pub async fn port_stream(&self, sid: &str, port: u16) -> Result<tokio::process::Child> {
        use tokio::io::AsyncReadExt;
        let mut cmd = tokio::process::Command::from(self.cmd(false));
        let bundle = self.bundle(sid);
        let client = bundle.join("client.json");
        let mut spec;
        if client.try_exists()? || bundle.join("browser.json").try_exists()? {
            // 浏览器模板的 PID 1 需要短暂切换身份。端口进程只能继承无能力的普通用户规格。
            let mut doc: V = serde_json::from_reader(File::open(client)?)?;
            doc["args"] = json!(["/bin/opensandbox-guest", "port", port.to_string()]);
            spec = tempfile::NamedTempFile::new_in(bundle)?;
            serde_json::to_writer(&mut spec, &doc)?;
            cmd.args(["exec", &format!("--process={}", spec.path().display()), sid]);
        } else {
            cmd.args([
                "exec",
                "--user=1000:1000",
                "--cwd=/home/user",
                sid,
                "/bin/opensandbox-guest",
                "port",
                &port.to_string(),
            ]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(memfd(&[])?)
            .kill_on_drop(true)
            .spawn()?;
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(6),
                child.stdout.as_mut().unwrap().read_u8()
            )
            .await,
            Ok(Ok(1))
        ) {
            return Err(Fault::new(
                502,
                "port_unavailable",
                "无法连接沙箱内的服务端口",
            ));
        }
        Ok(child)
    }
    pub fn ready(&self, sid: &str) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if self
                .rpc(sid, &json!({"op":"ping"}))
                .is_ok_and(|r| r["ok"] == true)
            {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(Fault::worker("客体未在期限内就绪"));
            }
            thread::sleep(Duration::from_millis(80));
        }
    }
    fn configure(&self, s: &Session) -> Result<(tempfile::TempPath, PathBuf)> {
        let c = &s.cfg;
        if !safe_id(&s.id) || !s.id.starts_with("rl-") || !safe_id(&c.image) {
            return Err(Fault::bad("无效的运行标识"));
        }
        // 签名文件视图只替换镜像根目录，工作盘和挂载卷仍按实例配置。
        let root_view = crate::distribution::runtime(&s.team, &c.image).map_err(|e| {
            tracing::warn!(error=%e,"模板挂载失败");
            Fault::worker("无法挂载已验证模板")
        })?;
        let shared = root_view.is_some();
        let image = match root_view {
            Some(root) => root,
            None => self.cache.join("images").canonicalize()?.join(&c.image),
        };
        if !image.is_dir() {
            return Err(Fault::worker("节点缺少指定版本的镜像"));
        }
        let bundle = self.bundle(&s.id);
        fs::create_dir_all(&bundle)?;
        // 仅为声明了协议的只读镜像启用。专用进程描述、浏览器和构建试跑都不复用客户端。
        let channel = !c.browser
            && !c.trial
            && c.network.get("transparent").is_none()
            && image
                .join(".opensandbox-channel-v1")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file());
        if channel {
            File::create(bundle.join("channel-v1"))?;
        }
        let mut env = vec![
            "PATH=/usr/bin:/bin".to_owned(),
            "HOME=/home/user".into(),
            "LANG=C.UTF-8".into(),
            "PYTHONNOUSERSITE=1".into(),
            "PYTHONDONTWRITEBYTECODE=1".into(),
        ];
        // 保持 runsc network=none，代理只经回环和可信端口桥通信。凭据不进入环境。
        if c.network["_proxy"] == true {
            env.extend(PROXY_ENV.map(str::to_owned));
        }
        let browser = c.browser;
        if !browser {
            for (k, v) in &c.env {
                env.push(format!("{k}={v}"))
            }
        }
        let mut mounts = vec![
            json!({"destination":"/dev/pts","type":"devpts","source":"devpts","options":["nosuid","noexec","newinstance","ptmxmode=0666","mode=0620","gid=5"]}),
            json!({"destination":"/proc","type":"proc","source":"proc"}),
            json!({"destination":"/tmp","type":"tmpfs","source":"tmpfs","options":["nosuid","nodev","mode=1777","size=16m"]}),
            json!({"destination":HOME,"type":"bind","source":self.work(&s.id),"options":["rbind","rw","nodev","nosuid"]}),
        ];
        if shared && c.mounts.iter().any(|m| !m.path.starts_with("/mnt/live/")) {
            // 卷名在构建时未知，使用实例私有的只读挂载点目录，避免改写模板或泄露卷名。
            let mount_dir = bundle.join("volume-targets");
            use std::os::unix::fs::PermissionsExt;
            for name in ["live", "inputs"].into_iter().chain(
                c.mounts
                    .iter()
                    .filter_map(|m| m.path.strip_prefix("/mnt/"))
                    .filter(|name| safe_id(name)),
            ) {
                fs::create_dir_all(mount_dir.join(name))?;
                fs::set_permissions(mount_dir.join(name), fs::Permissions::from_mode(0o755))?;
            }
            fs::set_permissions(&mount_dir, fs::Permissions::from_mode(0o755))?;
            mounts.push(
                json!({"type":"bind","source":mount_dir,"destination":"/mnt",
                "options":["rbind","ro","nodev","nosuid"]}),
            );
        }
        if let Some(artifact) = &c.artifact {
            mounts.extend(artifact.mounts(&s.team, s.state == "resuming", &bundle)?);
        }
        if c.exclusive.starts_with("subtask:") && c.meta.contains_key("readOnlyInputs") {
            mounts.push(crate::subtasks::input_mount(&bundle)?);
        }
        // 升级前已有 /mnt/live 静态卷的会话仍按原配置恢复，不允许动态子挂载遮盖它。
        if !c.mounts.iter().any(|m| m.path == "/mnt/live") {
            let hot = crate::hotmount::prepare(self, &s.id)?;
            mounts.push(json!({"type":"bind","source":hot,"destination":"/mnt/live",
                "options":["rbind","rw","nodev","nosuid"]}));
        }
        for m in &c.mounts {
            if m.path.starts_with("/mnt/live/") {
                crate::hotmount::bind(self, &s.id, m)?;
                continue;
            }
            let mut volume = self.volume(&m.id).join("disk");
            if !disk::mounted(&volume) {
                return Err(Fault::worker("存储卷未就绪"));
            }
            if !m.sub_path.is_empty() {
                let target = bundle.join("binds").join(&m.id);
                disk::bind_subdir(&volume, &m.sub_path, &target)?;
                volume = target;
            }
            mounts.push(json!({"type":"bind","source":volume,"destination":m.path,
                "options":["rbind",if m.read_only{"ro"}else{"rw"},"nodev","nosuid"]}));
        }
        let mem = c.shape.memory as u64 * MIB;
        let mut spec = json!({
            "ociVersion":"1.0.2","root":{"path":image,"readonly":true},"hostname":"opensandbox",
            "process":{"terminal":false,"user":{"uid":1000,"gid":1000},
                "args":["/bin/opensandbox-guest","kernel"],"env":env,"cwd":HOME,
                "noNewPrivileges":true,"capabilities":{},
                "rlimits":[{"type":"RLIMIT_NOFILE","hard":256,"soft":256},{"type":"RLIMIT_NPROC","hard":64,"soft":64}]},
            "mounts":mounts,
            "linux":{"cgroupsPath":format!("/{}",s.id),
                "resources":{"memory":{"limit":mem,"swap":mem},
                    "cpu":{"quota":(c.shape.cpu*100000.) as i64,"period":100000},"pids":{"limit":192}},
                "namespaces":(["pid","mount","ipc","uts","network"].map(|k|json!({"type":k})))}
        });
        if browser {
            // 只读镜像的引导程序先派生独立 UID 并清空能力。用户变量经密封 fd 延后读取，
            // 切换身份前不让动态链接器、初始化代码或工作目录接触客户提供的输入。
            let process = &mut spec["process"];
            // runsc 默认把容器启动能力复制给后续 exec。显式使用独立、无能力的 OCI
            // 进程描述文件，既不传播引导身份，也不把客户输入写入节点目录。
            let mut client = process.clone();
            client["args"] = json!(["/bin/opensandbox-guest"]);
            disk::atomic(&bundle.join("client.json"), &client)?;
            client["user"]["uid"] = json!(1001);
            client["cwd"] = json!("/");
            disk::atomic(&bundle.join("browser.json"), &client)?;
            process["args"] = json!(["/bin/opensandbox-guest", "browser-init"]);
            process["cwd"] = json!("/");
            process["capabilities"] = json!({"bounding":["CAP_SETUID"],"permitted":["CAP_SETUID"],"effective":["CAP_SETUID"],"inheritable":["CAP_SETUID"],"ambient":["CAP_SETUID"]});
        }
        transparent::attach(&bundle, &c.network, &mut spec)?;
        // 同模板与 Fork 已复用只读文件页。小型目录缓存减少重复查找，不缓存客体写入。
        // 旧镜像没有标记，恢复检查点时必须沿用当时的挂载参数。
        if channel {
            let cache_assets = c.artifact.is_some()
                && image
                    .join(".opensandbox-asset-cache-v1")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file());
            spec["process"]["args"]
                .as_array_mut()
                .unwrap()
                .push(json!("channel-v1"));
            for mount in spec["mounts"].as_array_mut().unwrap() {
                if mount["type"] == "bind" {
                    let cache = bind_cache(mount, cache_assets);
                    mount["options"].as_array_mut().unwrap().push(json!(cache));
                }
            }
        }
        let path = bundle.join("config.json");
        disk::atomic(&path, &spec)?;
        // OCI 初始化时需要明文，完成后立即清除。进程被强制终止的残留由节点接管时清除。
        Ok((tempfile::TempPath::try_from_path(path)?, image))
    }
    pub fn start(&self, s: &Session) -> Result<()> {
        if s.cfg.network.get("transparent").is_some() {
            return self.cold_start(s);
        }
        if let Some(rule) = self.seed_rule(s) {
            return self.start_seed(s, rule);
        }
        self.cold_start(s)
    }
    fn cold_start(&self, s: &Session) -> Result<()> {
        let (_spec, root) = self.configure(s)?;
        let sampling = prefetch::start_at(root, &s.cfg.image);
        disk::mount(&self.work(&s.id), s.cfg.shape.disk)?;
        let bundle = format!("--bundle={}", self.bundle(&s.id).display());
        let mut args = vec!["run", "--detach", &bundle];
        let mut data = vec![];
        if s.cfg.browser {
            args.push("--pass-fd=0:5");
            data = serde_json::to_vec(&s.cfg.env)?;
        }
        args.push(&s.id);
        self.invoke_net(
            &args,
            &data,
            25,
            true,
            s.cfg.network.get("transparent").is_some(),
        )?;
        self.ready(&s.id)?;
        if s.cfg.browser
            && self.rpc(&s.id, &json!({"op":"browser","action":"screen"}))?["available"] != true
        {
            return Err(Fault::worker("隔离浏览器未就绪"));
        }
        self.initialize(s)?;
        if let Some(done) = sampling {
            let _ = done.send(());
        }
        Ok(())
    }
    pub fn initialize(&self, s: &Session) -> Result<()> {
        let command = |op: &str, cmd: &str| {
            self.rpc(
                &s.id,
                &json!({"op":op,"argv":["/bin/bash","-c",cmd],
            "cwd":HOME,"env":s.cfg.env,"seconds":5,"service":true}),
            )
        };
        // 初始化是有时限的前台任务，失败后不启动服务或发放实例。
        if !s.cfg.hooks.init.is_empty() && command("command", &s.cfg.hooks.init)?["exitCode"] != 0 {
            return Err(Fault::worker("模板初始化失败"));
        }
        if !s.cfg.start.is_empty() && command("spawn", &s.cfg.start)?["pid"].is_null() {
            return Err(Fault::worker("模板启动命令失败"));
        }
        if !s.cfg.ready.is_empty() {
            let deadline = Instant::now() + Duration::from_secs(12);
            while command("command", &s.cfg.ready)?["exitCode"] != 0 {
                if Instant::now() > deadline {
                    return Err(Fault::worker("模板未通过就绪检查"));
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        Ok(())
    }
    pub fn is_paused(&self, sid: &str) -> Result<bool> {
        let state: V = serde_json::from_slice(&self.invoke(&["state", sid], &[], 5, false)?)?;
        match state["status"].as_str() {
            Some("paused") => Ok(true),
            Some("running") => Ok(false),
            _ => Err(Fault::worker("客体进程已退出或状态未知")),
        }
    }
    pub fn resize(&self, sid: &str, target: Shape) -> Result<Stats> {
        // 只挂起客体任务。冻结整个 cgroup 会同时挂起 systrap 工作线程，
        // 后续快照可能无法完成。重启时复用已挂起的安全点，避免二次暂停。
        if !self.is_paused(sid)? {
            self.invoke(&["pause", sid], &[], 8, false)?;
        }
        let result = disk::apply_limits(sid, &self.work(sid), target);
        self.invoke(&["resume", sid], &[], 8, false)?;
        result
    }
    pub fn delete(&self, sid: &str) -> Result<()> {
        self.stop(sid)?;
        self.detach(sid)
    }
    pub fn stop(&self, sid: &str) -> Result<()> {
        self.drain_command(sid);
        self.invoke(&["delete", "--force", sid], &[], 25, false)?;
        // 查询失败不能被当作空组写进删除回执。只有组已移除或明确上报空组，才继续卸载。
        let group = disk::group(sid);
        match fs::read_to_string(group.join("cgroup.events")) {
            Ok(status) if status.lines().any(|line| line == "populated 0") => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !group.try_exists()? => {}
            _ => return Err(Fault::worker("沙箱进程退出未确认")),
        }
        Ok(())
    }
    pub fn detach(&self, sid: &str) -> Result<()> {
        transparent::detach(&self.bundle(sid))?;
        crate::hotmount::detach(self, sid)?;
        let binds = self.bundle(sid).join("binds");
        if binds.try_exists()? {
            for entry in fs::read_dir(&binds)? {
                let target = entry?.path();
                disk::detach(&target)?;
                // 锚点只能删空目录，绝不递归清理仍可能指向共享卷的路径。
                fs::remove_dir(target)?;
            }
            fs::remove_dir(&binds)?;
        }
        disk::detach(&self.work(sid))
    }
    pub fn checkpoint(&self, s: &Session) -> Result<u64> {
        let bundle = self.bundle(&s.id);
        let temp = bundle.join("pending");
        disk::remove(&temp)?;
        disk::remove(&self.snapshot(&s.id))?;
        if s.disk_paused {
            let bytes = self.capture_copy(s, &temp, false)?;
            fs::rename(temp, self.snapshot(&s.id))?;
            self.delete(&s.id)?;
            return Ok(bytes);
        }
        self.capture_state(&s.id)?;
        self.publish(s)
    }
    pub(crate) fn capture_state(&self, sid: &str) -> Result<()> {
        if self.bundle(sid).join("resolv.conf").try_exists()? {
            return Err(Fault::conflict("透明网络不支持内存检查点"));
        }
        let bundle = self.bundle(sid);
        let temp = bundle.join("pending");
        self.invoke(
            &[
                "checkpoint",
                &format!("--image-path={}", temp.display()),
                sid,
            ],
            &[],
            85,
            false,
        )?;
        // 进程已停写。捕获点在复制工作盘前持久化，复制中断能从原挂载重新发布。
        fs::rename(temp, bundle.join("captured"))?;
        Ok(())
    }
    pub fn publish(&self, s: &Session) -> Result<u64> {
        let stage = self.bundle(&s.id).join("captured");
        let disk = self.work(&s.id);
        if !disk::mounted(&disk) {
            return Err(Fault::worker("原工作盘已丢失"));
        }
        let temp = self.bundle(&s.id).join("pending");
        disk::remove(&temp)?;
        // checkpoint 成功后客体已停写。释放 runsc 与密封可以并行，工作盘必须等两者
        // 成功才卸载；任一步失败仍保留 captured 和挂载，供对账重新发布。
        let (bytes, ()) = crate::checkpoint::parallel_parts(
            || Checkpoint::of(s).save(&temp, &disk, Some(&stage)),
            || self.stop(&s.id),
        )?;
        fs::rename(temp, self.snapshot(&s.id))?;
        disk::remove(&stage)?;
        self.detach(&s.id)?;
        Ok(bytes)
    }
    // 实例锁内，runsc 在内核切换并保存状态后才成功返回；再确认进程组仍存活。
    // 超时、纠偏和幂等重试仍通过 runsc state 核对未知状态，不能重复挂起。
    pub fn transition_light(&self, sid: &str, sleep: bool) -> Result<()> {
        if !safe_id(sid) || !sid.starts_with("rl-") {
            return Err(Fault::bad("无效的运行标识"));
        }
        if let Some(result) = self.try_freezer(sid, sleep) {
            result?;
        } else {
            let action = if sleep { "pause" } else { "resume" };
            self.invoke(&[action, sid], &[], 8, false)?;
        }
        if !disk::populated(sid) {
            return Err(Fault::worker("运行时尚未确认休眠状态，请重试"));
        }
        Ok(())
    }
    // 浅休眠只冻结客体进程，保留挂载、内存与运行时。重试不对同一个客体重复发 pause。
    pub fn freeze(&self, sid: &str) -> Result<()> {
        if !self.is_paused(sid)? {
            self.invoke(&["pause", sid], &[], 8, false)?;
        }
        Ok(())
    }
    pub fn unfreeze(&self, sid: &str) -> Result<()> {
        if self.is_paused(sid)? {
            self.invoke(&["resume", sid], &[], 8, false)?;
        }
        Ok(())
    }
    pub fn capture_copy(&self, s: &Session, dest: &Path, memory: bool) -> Result<u64> {
        let work = self.work(&s.id);
        if !disk::mounted(&work) {
            return Err(Fault::worker("原工作盘已丢失"));
        }
        // 另存快照要解冻原进程。显式只盘暂停则保持冻结直到原子发布，失败由对账解冻。
        if memory {
            self.transition_light(&s.id, true)?;
        } else {
            self.freeze(&s.id)?;
        }
        let result = (|| {
            let checkpoint = Checkpoint::of(s);
            if !memory {
                return checkpoint.save(dest, &work, None);
            }
            // runsc 的暂停可嵌套。外层冻结覆盖工作盘归档；内层保存结束后只撤销自己的暂停。
            // 原始内存只在节点私有临时目录中出现，不能放到对外发布的快照目录。
            let state = tempfile::Builder::new()
                .prefix("capturing-")
                .tempdir_in(self.bundle(&s.id))?;
            self.invoke(
                &[
                    "checkpoint",
                    "--leave-running",
                    &format!("--image-path={}", state.path().display()),
                    &s.id,
                ],
                &[],
                85,
                false,
            )?;
            checkpoint.save(dest, &work, Some(state.path()))
        })();
        if !s.disk_paused {
            self.transition_light(&s.id, false)?;
        }
        result
    }
    pub fn restore(&self, s: &Session, source: &Path, origin: &str, generation: u64) -> Result<()> {
        self.restore_named(s, source, origin, generation, !s.disk_paused)
    }
    pub fn restore_named(
        &self,
        s: &Session,
        source: &Path,
        origin: &str,
        generation: u64,
        memory: bool,
    ) -> Result<()> {
        disk::mount(&self.work(&s.id), s.cfg.shape.disk)?;
        let temp = tempfile::Builder::new()
            .prefix("unsealing-")
            .tempdir_in(self.bundle(&s.id))?;
        Checkpoint {
            origin,
            generation,
            image: &s.cfg.image,
        }
        .load(
            source,
            memory,
            Some(&self.work(&s.id)),
            memory.then_some(temp.path()),
        )?;
        if !memory {
            // 先恢复工作盘，再执行原镜像的启动命令和就绪检查，不继承旧内存、进程及 /tmp。
            return self.start(s);
        }
        self.restore_state(s, temp.path())
    }
    pub(crate) fn restore_state(&self, s: &Session, state: &Path) -> Result<()> {
        if s.cfg.network.get("transparent").is_some() {
            return Err(Fault::conflict("透明网络不支持内存恢复"));
        }
        let _spec = self.configure(s)?;
        // 仅分离页文件的未压缩镜像能后台读页。旧快照和显式关闭时仍同步恢复。
        // runsc 接管页文件描述符后，临时解密目录可正常清理，交付仍需客体就绪。
        let background = state.join("pages.img").is_file()
            && state.join("pages_meta.img").is_file()
            && std::env::var("OPENSANDBOX_LAZY_RESTORE").as_deref() != Ok("0");
        self.invoke(
            &[
                "restore",
                "--detach",
                &format!("--background={background}"),
                &format!("--bundle={}", self.bundle(&s.id).display()),
                &format!("--image-path={}", state.display()),
                &s.id,
            ],
            &[],
            85,
            true,
        )?;
        self.ready(&s.id)
    }
}
