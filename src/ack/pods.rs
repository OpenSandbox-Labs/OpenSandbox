//! 根据 API Server 确认的身份回收和接管。控制器重启时只看自己的会话，不遍历其他命名空间。
use super::*;
use std::collections::HashMap;

fn owner() -> String {
    digest(format!(
        "{}{}/{}",
        crate::store::env_or("OPENSANDBOX_K8S_CONTROLLER", ""),
        crate::store::scope(),
        crate::store::node_id()
    ))[..24]
        .to_string()
}

fn selector() -> String {
    format!(
        "app.kubernetes.io/name=opensandbox-sandbox,opensandbox.io/controller={}",
        owner()
    )
}

fn valid_image(image: &str) -> bool {
    image.split_once("@sha256:").is_some_and(|(name, sum)| {
        !name.is_empty() && sum.len() == 64 && sum.bytes().all(|x| x.is_ascii_hexdigit())
    })
}

fn manifest(e: &Engine, s: &Session) -> Result<V> {
    let image = std::env::var("OPENSANDBOX_K8S_IMAGE").ok();
    let bootstrap = image.is_none();
    let image = image.unwrap_or_else(|| crate::store::env_or("OPENSANDBOX_K8S_BOOTSTRAP_IMAGE", ""));
    if !valid_image(&image) {
        return Err(Fault::worker("Kubernetes 执行池需要固定摘要的运行镜像"));
    }
    let shape = s.cfg.shape;
    let resources = json!({"cpu":format!("{}m",(shape.cpu*1000.).round() as u64),"memory":format!("{}Mi",shape.memory)});
    // 只有受信启动器创建嵌套挂载和用户命名空间。无宿主目录、特权容器、宿主网络或集群令牌。
    let mut container = json!({"name":"runtime","image":image,"imagePullPolicy":"IfNotPresent","workingDir":"/opensandbox",
        "env":[{"name":"OPENSANDBOX_SANDBOX_POD","value":"1"},{"name":"OPENSANDBOX_POD_SESSION","value":s.id}],
        "securityContext":{"capabilities":{"add":["SYS_ADMIN","SYS_PTRACE","NET_ADMIN","SYS_CHROOT","SETPCAP","SYS_RESOURCE","DAC_READ_SEARCH"]},
            "seccompProfile":{"type":"Unconfined"}},
        "resources":{"limits":resources,"requests":resources},
        "resizePolicy":[{"resourceName":"cpu","restartPolicy":"NotRequired"},{"resourceName":"memory","restartPolicy":"NotRequired"}],
        // 缩短启动标记写入后等待下一次就绪检查的时间，仍需同时确认运行文件可执行。
        "readinessProbe":{"exec":{"command":["/bin/sh","-ec","test -x /opensandbox/opensandbox && test -f /tmp/opensandbox-ready"]},"periodSeconds":1,"timeoutSeconds":3,"failureThreshold":3}
    });
    // Ubuntu 默认容器策略禁止挂载。单机仅为受信启动器选择安装时加载的独立策略。
    if crate::store::env_or("OPENSANDBOX_SINGLE_NODE", "") == "1" {
        container["securityContext"]["appArmorProfile"] =
            json!({"type":"Localhost","localhostProfile":"opensandbox-runner"});
    }
    // 临时层用于捕获状态及已核准的只读应用，不等于租户可写工作盘。仅 CPU/内存参与原地变配。
    container["resources"]["requests"]["ephemeral-storage"] = json!("128Mi");
    container["resources"]["limits"]["ephemeral-storage"] = json!("6Gi");
    let mut spec = json!({"restartPolicy":"Never","terminationGracePeriodSeconds":2,"automountServiceAccountToken":false,"enableServiceLinks":false,
        "nodeSelector":{"kubernetes.io/arch":"amd64","opensandbox.io/runtime":"gvisor"},
        "tolerations":[{"key":"opensandbox.io/runtime","operator":"Equal","value":"gvisor","effect":"NoSchedule"}]});
    if bootstrap && let Ok(claim) = std::env::var("OPENSANDBOX_K8S_IMAGE_PVC") {
        // 未发布的新版本不能抢用旧目录。恢复旧会话时始终按原镜像摘要定位两个只读层。
        if !safe_id(&s.cfg.image) {
            return Err(Fault::bad("镜像标识无效"));
        }
        let pinned = Path::new(".cache/ack/releases").join(&s.cfg.image);
        let release = if pinned.try_exists()? {
            fs::read_to_string(pinned)?
        } else if s.cfg.image == e.image && !Path::new(".cache/ack/images").try_exists()? {
            fs::read_to_string(".cache/ack/release")?
        } else {
            return Err(Fault::worker("该版本的执行镜像尚未发布"));
        };
        let layers = release.lines().collect::<Vec<_>>();
        if layers.len() != 2
            || layers
                .iter()
                .any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(Fault::worker("运行环境尚未发布"));
        }
        spec["volumes"] =
            json!([{"name":"images","persistentVolumeClaim":{"claimName":claim,"readOnly":true}}]);
        container["volumeMounts"] = json!([
            {"name":"images","mountPath":"/opt/base","readOnly":true,"subPath":format!("base/{}",layers[0])},
            {"name":"images","mountPath":"/opt/runner","readOnly":true,"subPath":format!("runner/{}",layers[1])}]);
        container["command"] = json!(["/bin/sh", "-ec", include_str!("../../deploy/ack/cache.sh")]);
    } else if bootstrap {
        // 临时发布通道只适用于还没有私有镜像仓库的环境，签名链接仅驻留在 Secret 中。
        let name = crate::store::env_or("OPENSANDBOX_K8S_RELEASE", "opensandbox-runtime-release");
        spec["volumes"] =
            json!([{"name":"release","secret":{"secretName":name,"defaultMode":256}}]);
        container["volumeMounts"] =
            json!([{"name":"release","mountPath":"/run/release","readOnly":true}]);
        container["command"] = json!(["/bin/sh", "-ec", include_str!("../../deploy/ack/boot.sh")]);
    }
    if let Ok(secret) = std::env::var("OPENSANDBOX_K8S_PULL_SECRET") {
        spec["imagePullSecrets"] = json!([{"name":secret}]);
    }
    let previous = e.bundle(&s.id).join("last-node");
    if previous.is_file() && std::env::var("OPENSANDBOX_K8S_SPREAD_RESTORE").as_deref() == Ok("1") {
        // 演练迁移时强制避开上一节点。常规恢复交由调度器依据可用容量放置。
        spec["affinity"] = json!({"nodeAffinity":{"requiredDuringSchedulingIgnoredDuringExecution":{
            "nodeSelectorTerms":[{"matchExpressions":[{"key":"kubernetes.io/hostname","operator":"NotIn","values":[fs::read_to_string(previous)?]}]}]}}});
    }
    // 只给同命名空间、同摘要的预热节点加分，保留迁移演练的硬约束。命中与否由 kubelet 判断。
    let (_, sum) = image.split_once("@sha256:").unwrap();
    spec["affinity"]["podAffinity"] = json!({
        "preferredDuringSchedulingIgnoredDuringExecution":[{
            "weight":100,
            "podAffinityTerm":{
                "topologyKey":"kubernetes.io/hostname",
                "labelSelector":{"matchLabels":{
                    "app.kubernetes.io/name":"opensandbox-image-cache",
                    "opensandbox.io/cache-digest":&sum[..32]
                }}
            }
        }]
    });
    spec["containers"] = json!([container]);
    Ok(
        json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":pod_name(&s.id),"namespace":crate::pools::executor_namespace()?,
        "labels":{"app.kubernetes.io/name":"opensandbox-sandbox","app.kubernetes.io/managed-by":"opensandbox",
            "opensandbox.io/controller":owner(),"opensandbox.io/session":s.id,"opensandbox.io/generation":(s.generation+1).to_string()}},
        "spec":spec}),
    )
}

fn checked(pod: &V, sid: &str) -> Result<()> {
    let meta = &pod["metadata"];
    if !safe_id(sid)
        || !sid.starts_with("rl-")
        || meta["name"] != pod_name(sid)
        || meta["labels"]["opensandbox.io/controller"] != owner()
        || meta["labels"]["opensandbox.io/session"] != sid
        || meta["labels"]["app.kubernetes.io/name"] != "opensandbox-sandbox"
        || !meta["uid"].is_string()
    {
        return Err(Fault::conflict("Pod 归属不匹配，已阻止操作"));
    }
    Ok(())
}

fn get(sid: &str) -> Result<Option<V>> {
    let out = kube()
        .args([
            "get",
            "pod",
            &pod_name(sid),
            "--ignore-not-found",
            "-o",
            "json",
        ])
        .output()?;
    if !out.status.success() {
        return Err(offline());
    }
    if out.stdout.is_empty() {
        return Ok(None);
    }
    let row: V = serde_json::from_slice(&out.stdout)?;
    checked(&row, sid)?;
    Ok(Some(row))
}

// LIST 和 active 只用于调度检查。判定数据丢失前必须回读同一代 Pod，连接失败保留现场。
pub(crate) fn gone(e: &Engine, sid: &str) -> Result<bool> {
    if let Some(pod) = get(sid)? {
        if fs::read_to_string(e.bundle(sid).join("pod.uid"))? != pod["metadata"]["uid"] {
            return Err(Fault::conflict("Pod 代次不符，已停止接管"));
        }
        if !matches!(
            pod["status"]["phase"].as_str(),
            Some("Failed" | "Succeeded")
        ) {
            return Ok(false);
        }
    }
    channel::close(sid);
    let active = e.bundle(sid).join("active");
    if active.try_exists()? {
        fs::remove_file(active)?;
    }
    Ok(true)
}

pub(super) fn create(e: &Engine, s: &Session) -> Result<()> {
    let t = Instant::now();
    let doc = manifest(e, s)?;
    let pod = exchange(kube().args(["create", "-f", "-", "-o", "json"]), &doc)?;
    checked(&pod, &s.id)?;
    let uid = pod["metadata"]["uid"].as_str().unwrap();
    let dir = e.bundle(&s.id);
    fs::write(dir.join("pod.uid"), uid)?;
    // 等待调度和镜像分发。用 watch 而非每个实例持续轮询，终止时再读取状态确认同一代。
    let status = kube_timeout(162)
        .args([
            "wait",
            "--for=condition=Ready",
            "--timeout=155s",
            &format!("pod/{}", pod_name(&s.id)),
        ])
        .output()?;
    let current = get(&s.id)?.ok_or_else(offline)?;
    if current["metadata"]["uid"] != uid || !current["metadata"]["deletionTimestamp"].is_null() {
        return Err(Fault::conflict("启动期间 Pod 已变更"));
    }
    if !status.status.success()
        || current["status"]["phase"] != "Running"
        || current["status"]["containerStatuses"][0]["ready"] != true
    {
        tracing::warn!(sid=s.id,phase=?current["status"]["phase"],"sandbox pod readiness failed");
        return Err(Fault::new(
            503,
            "pod_not_ready",
            "执行 Pod 未就绪，请检查调度、节点和镜像分发",
        ));
    }
    let node = current["spec"]["nodeName"].as_str().ok_or_else(offline)?;
    fs::write(dir.join("last-node"), node)?;
    vpa::attach(e, s, &current)?;
    tracing::info!(
        sid = s.id,
        ms = t.elapsed().as_millis() as u64,
        "sandbox pod ready"
    );
    Ok(())
}

pub(super) fn remove(e: &Engine, sid: &str) -> Result<()> {
    let dir = e.bundle(sid);
    channel::close(sid);
    let current = get(sid)?;
    if let Some(pod) = &current {
        if dir.join("pod.uid").try_exists()?
            && fs::read_to_string(dir.join("pod.uid"))? != pod["metadata"]["uid"]
        {
            return Err(Fault::conflict("Pod 代次不符，未执行删除"));
        }
    }
    let filter = format!("{},opensandbox.io/session={sid}", selector());
    // 接管时本地标记可能丢失，按服务端归属回收；Pod 丢失时同样清理遗留策略。
    if dir.join("vpa").try_exists()?
        || (vpa::enabled()
            && current
                .as_ref()
                .is_none_or(|pod| pod["metadata"]["ownerReferences"][0]["kind"] == "Job"))
    {
        vpa::detach(e, sid, &filter)?;
    }
    if current.is_some() {
        let out = kube_timeout(38)
            .args([
                "delete",
                "pods",
                "-l",
                &filter,
                "--field-selector",
                &format!("metadata.name={}", pod_name(sid)),
                "--wait=true",
                "--timeout=32s",
                "--ignore-not-found=true",
            ])
            .output()?;
        if !out.status.success() || get(sid)?.is_some() {
            return Err(Fault::worker("未确认执行 Pod 已释放，保留回收任务"));
        }
    }
    for name in ["active", "pod.uid"] {
        let path = dir.join(name);
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(super) fn inventory(e: &Engine) -> Result<Vec<String>> {
    let out = kube()
        .args(["get", "pods", "-l", &selector(), "-o", "json"])
        .output()?;
    if !out.status.success() {
        return Err(offline());
    }
    let doc: V = serde_json::from_slice(&out.stdout)?;
    let mut rows = HashMap::new();
    for pod in doc["items"].as_array().ok_or_else(offline)? {
        let sid = pod["metadata"]["labels"]["opensandbox.io/session"]
            .as_str()
            .ok_or_else(offline)?;
        checked(pod, sid)?;
        rows.insert(sid, pod);
    }
    // 网络错误永远不等价于 Pod 已丢失，只有成功的同作用域清单才能驱动故障对账。
    for entry in fs::read_dir(&e.root)? {
        let entry = entry?;
        let sid = entry.file_name().to_string_lossy().to_string();
        let path = entry.path().join("active");
        if !sid.starts_with("rl-") || !path.is_file() {
            continue;
        }
        let Some(row) = rows.get(sid.as_str()) else {
            // Pod 在上一次 LIST 之后刚刚创建时，以单对象回读为准。
            if get(&sid)?.is_none() {
                let _ = fs::remove_file(path);
            }
            continue;
        };
        if matches!(
            row["status"]["phase"].as_str(),
            Some("Failed" | "Succeeded")
        ) && fs::read_to_string(&path)? == row["metadata"]["uid"]
        {
            let _ = fs::remove_file(path);
        }
    }
    Ok(rows.keys().map(|s| s.to_string()).collect())
}
