//! 单会话一个 VPA。只有上游 updater 能根据负载改资源，OpenSandbox 不代算推荐值、不做驱逐回退。
use super::*;

pub(crate) fn enabled() -> bool {
    super::enabled() && std::env::var("OPENSANDBOX_VPA").as_deref() == Ok("1")
}

fn resources(s: Shape) -> V {
    json!({"cpu":format!("{}m",(s.cpu*1000.).round() as u64),"memory":format!("{}Mi",s.memory)})
}

pub(super) fn attach(e: &Engine, s: &Session, pod: &V) -> Result<()> {
    let Some(bounds) = s.cfg.autoscaling else {
        return Ok(());
    };
    let name = pod_name(&s.id);
    let labels = &pod["metadata"]["labels"];
    let meta = json!({"name":name,"labels":labels});
    // Job 支持 Never 和零重试。唯一选择器接管已就绪的同代 Pod，保留原执行通道。
    // 不把用户数据放进 Job，若原 Pod 已丢失，替身不能启动客体。
    let template = json!({"metadata":{"labels":labels},"spec":{
        "restartPolicy":"Never","automountServiceAccountToken":false,
        "containers":[{"name":"runtime","image":pod["spec"]["containers"][0]["image"],
        "command":["/bin/false"],"resources":pod["spec"]["containers"][0]["resources"]}]
    }});
    let job = json!({"apiVersion":"batch/v1","kind":"Job","metadata":meta,"spec":{
        "parallelism":1,"completions":1,"backoffLimit":0,"podReplacementPolicy":"Failed",
        "manualSelector":true,"selector":{"matchLabels":labels},"template":template}});
    let dir = e.bundle(&s.id);
    fs::write(dir.join("vpa"), b"1")?;
    let created = exchange(kube().args(["create", "-f", "-", "-o", "json"]), &job)?;
    let uid = created["metadata"]["uid"].as_str().ok_or_else(offline)?;
    let wait = kube_timeout(25)
        .args([
            "wait",
            "--timeout=20s",
            &format!("pod/{name}"),
            &format!("--for=jsonpath={{.metadata.ownerReferences[0].uid}}={uid}"),
        ])
        .output()?;
    if !wait.status.success() {
        return Err(Fault::worker("VPA 工作负载未绑定原 Pod"));
    }
    let vpa = json!({"apiVersion":"autoscaling.k8s.io/v1","kind":"VerticalPodAutoscaler","metadata":meta,
        "spec":{"targetRef":{"apiVersion":"batch/v1","kind":"Job","name":name},
        "updatePolicy":{"updateMode":"InPlace","minReplicas":1},
        "resourcePolicy":{"containerPolicies":[{"containerName":"runtime","mode":"Auto",
          "controlledResources":["cpu","memory"],"controlledValues":"RequestsAndLimits",
          "minAllowed":resources(bounds.min),"maxAllowed":resources(bounds.max)}]}}});
    exchange(kube().args(["create", "-f", "-", "-o", "json"]), &vpa)?;
    Ok(())
}

pub(super) fn detach(e: &Engine, sid: &str, selector: &str) -> Result<()> {
    let path = e.bundle(sid).join("vpa");
    // 先停止更新，再解除所有权；原 Pod 的删除仍由 OpenSandbox 的 UID 核验路径执行。
    for kind in ["verticalpodautoscalers.autoscaling.k8s.io", "jobs.batch"] {
        let result = kube_timeout(45)
            .args([
                "delete",
                kind,
                "-l",
                selector,
                "--cascade=orphan",
                "--timeout=35s",
                "--ignore-not-found=true",
                "--wait=true",
            ])
            .output()?;
        if !result.status.success() {
            return Err(offline());
        }
    }
    if path.try_exists()? {
        fs::remove_file(path)?;
    }
    Ok(())
}
