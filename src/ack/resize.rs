//! Pod 原地变配只改 CPU 和内存。父模块已挂起客体、核算缩容下界，完成后再核对 cgroup 和工作盘。
use crate::model::{Fault, Result, Shape};
use serde_json::{Value as V, json};
use std::{
    thread,
    time::{Duration, Instant},
};

fn unknown() -> Fault {
    Fault::new(
        503,
        "resize_unknown",
        "未确认 Pod 变配或回滚结果，需保留资源等待对账",
    )
}

// kubectl 的报错可能含内部地址、凭据或准入策略正文，业务错误只返回分类。
fn get(name: &str) -> Result<V> {
    let out = super::kube()
        .args(["get", "pod", name, "-o", "json"])
        .output()?;
    if !out.status.success() {
        return Err(Fault::worker("无法读取 ACK 沙箱 Pod"));
    }
    serde_json::from_slice(&out.stdout).map_err(|_| Fault::worker("ACK Pod 状态无法解析"))
}

// 规格以 250m 和整 MiB 为步长。按 Kubernetes 对这两类数量的规范写法核对回包。
fn resources(shape: Shape) -> V {
    let cpu = if shape.cpu.fract() == 0. {
        shape.cpu.to_string()
    } else {
        format!("{}m", (shape.cpu * 1000.) as u32)
    };
    let memory = if shape.memory % 1024 == 0 {
        format!("{}Gi", shape.memory / 1024)
    } else {
        format!("{}Mi", shape.memory)
    };
    json!({"cpu":cpu,"memory":memory})
}

fn matches_limits(actual: &V, expected: &V) -> bool {
    ["limits", "requests"].iter().all(|part| {
        ["cpu", "memory"]
            .iter()
            .all(|k| actual[*part][*k] == expected[*k])
    })
}

fn runtime(pod: &V) -> &V {
    &pod["status"]["containerStatuses"][0]
}

fn check_identity(pod: &V, sid: &str) -> Result<()> {
    let container = &pod["spec"]["containers"][0];
    let status = runtime(pod);
    if pod["metadata"]["labels"]["opensandbox.io/session"] != sid
        || !pod["metadata"]["uid"].is_string()
        || !pod["metadata"]["resourceVersion"].is_string()
        || !pod["metadata"]["generation"].is_u64()
        || !pod["metadata"]["deletionTimestamp"].is_null()
        || pod["status"]["phase"] != "Running"
        || pod["status"]["qosClass"] != "Guaranteed"
        || pod["spec"]["containers"]
            .as_array()
            .is_none_or(|c| c.len() != 1)
        || container["name"] != "runtime"
        || status["name"] != "runtime"
        || !status["containerID"].is_string()
        || !status["restartCount"].is_u64()
        || !status["state"]["running"].is_object()
    {
        return Err(Fault::conflict("ACK Pod 身份或运行状态不符合原地变配条件"));
    }
    if container["resizePolicy"]
        .as_array()
        .is_some_and(|policies| policies.iter().any(|p| p["restartPolicy"] != "NotRequired"))
    {
        return Err(Fault::conflict("ACK Pod 变配策略要求重启容器"));
    }
    Ok(())
}

fn unchanged(original: &V, current: &V) -> bool {
    original["metadata"]["uid"] == current["metadata"]["uid"]
        && original["metadata"]["labels"]["opensandbox.io/session"]
            == current["metadata"]["labels"]["opensandbox.io/session"]
        && runtime(original)["containerID"] == runtime(current)["containerID"]
        && runtime(original)["restartCount"] == runtime(current)["restartCount"]
        && current["metadata"]["deletionTimestamp"].is_null()
        && runtime(current)["state"]["running"].is_object()
}

fn submit(name: &str, current: &V, target: &V) -> Result<V> {
    // 同名新 Pod、并发变配、准入侧重排均不能套用旧值。只提交一次，不能重放结果未知的写入。
    let patch = json!([
        {"op":"test","path":"/metadata/uid","value":current["metadata"]["uid"]},
        {"op":"test","path":"/metadata/resourceVersion","value":current["metadata"]["resourceVersion"]},
        {"op":"test","path":"/spec/containers/0/name","value":"runtime"},
        {"op":"replace","path":"/spec/containers/0/resources/requests/cpu","value":target["cpu"]},
        {"op":"replace","path":"/spec/containers/0/resources/requests/memory","value":target["memory"]},
        {"op":"replace","path":"/spec/containers/0/resources/limits/cpu","value":target["cpu"]},
        {"op":"replace","path":"/spec/containers/0/resources/limits/memory","value":target["memory"]}
    ]);
    let out = super::kube()
        .args([
            "patch",
            "pod",
            name,
            "--subresource=resize",
            "--type=json",
            "-p",
        ])
        .arg(patch.to_string())
        .args(["-o", "json"])
        .output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        if msg.contains("allocatable") || msg.contains("exceeded quota") {
            return Err(Fault::capacity());
        }
        if msg.contains("(Invalid)")
            || msg.contains("(Conflict)")
            || msg.contains("test failed")
            || msg.contains("The request is invalid")
        {
            return Err(Fault::conflict("Pod 版本已变化或原地变配未通过准入"));
        }
        if msg.contains("(Forbidden)") {
            return Err(Fault::worker(
                "ACK 拒绝原地变配，请检查 pods/resize 授权和准入策略",
            ));
        }
        return Err(unknown());
    }
    serde_json::from_slice(&out.stdout).map_err(|_| unknown())
}

fn settled(pod: &V, target: &V) -> Result<bool> {
    let status = &pod["status"];
    let container = runtime(pod);
    // spec 更新仅代表提交成功。kubelet 必须已观察到目标代次，且实际分配和运行时值都一致。
    if !status["observedGeneration"].is_null()
        && status["observedGeneration"] != pod["metadata"]["generation"]
    {
        return Ok(false);
    }
    for c in status["conditions"].as_array().into_iter().flatten() {
        if c["status"] != "True" {
            continue;
        }
        if c["type"] == "PodResizePending" {
            if matches!(c["reason"].as_str(), Some("Deferred" | "Infeasible")) {
                return Err(Fault::capacity());
            }
            return Ok(false);
        }
        if c["type"] == "PodResizeInProgress" {
            // kubelet 使用上次内存采样拒绝缩容时仍会在同一代继续执行，Error 也不是终态。
            // 这里只重读原提交，不重发 patch。真正失败由有界等待和带版本的撤回处理。
            return Ok(false);
        }
    }
    let allocated = &container["allocatedResources"];
    Ok(container["ready"] == true
        && matches_limits(&container["resources"], target)
        && (allocated.is_null()
            || (allocated["cpu"] == target["cpu"] && allocated["memory"] == target["memory"])))
}

fn wait(name: &str, original: &V, generation: &V, target: &V, shrinking: bool) -> Result<()> {
    // 客体已静止，节点侧的工作集采样可能仍在高位。给缩内存留出下一次采样和调谐的时间。
    let budget = Duration::from_secs(if shrinking { 30 } else { 12 });
    let deadline = Instant::now() + budget;
    loop {
        let current = get(name)?;
        if !unchanged(original, &current)
            || current["metadata"]["generation"] != *generation
            || !matches_limits(&current["spec"]["containers"][0]["resources"], target)
        {
            return Err(unknown());
        }
        if settled(&current, target)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Fault::worker("等待 ACK 节点应用 Pod 新规格超时"));
        }
        thread::sleep(Duration::from_millis(250));
    }
}

pub(super) fn patch(sid: &str, before: Shape, target: Shape) -> Result<()> {
    let name = super::pod_name(sid);
    let original = get(&name)?;
    check_identity(&original, sid)?;
    let old = resources(before);
    let new = resources(target);
    if !matches_limits(&original["spec"]["containers"][0]["resources"], &old)
        || !settled(&original, &old)?
    {
        return Err(Fault::conflict("ACK Pod 实际规格与变配前记录不一致"));
    }
    if old == new {
        return Ok(());
    }
    let accepted = submit(&name, &original, &new)?;
    let generation = &accepted["metadata"]["generation"];
    if !unchanged(&original, &accepted) || !generation.is_u64() {
        return Err(unknown());
    }
    let Err(failure) = wait(
        &name,
        &original,
        generation,
        &new,
        target.memory < before.memory,
    ) else {
        return Ok(());
    };
    rollback(&name, &original, generation, &new).map_err(|_| unknown())?;
    Err(failure)
}

fn rollback(name: &str, original: &V, generation: &V, new: &V) -> Result<()> {
    // 只能撤销本次写入。若另一操作先变更规格或运行实体被替换，留给上层按实际状态对账。
    let current = get(name)?;
    if !unchanged(original, &current)
        || current["metadata"]["generation"] != *generation
        || !matches_limits(&current["spec"]["containers"][0]["resources"], new)
    {
        return Err(unknown());
    }
    let old = &original["spec"]["containers"][0]["resources"]["requests"];
    let restored = submit(name, &current, old)?;
    wait(
        name,
        original,
        &restored["metadata"]["generation"],
        old,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // 只允许 tests/ack-resize.sh 创建的短命实例，常规 cargo test 不连接集群。
    #[test]
    #[ignore = "需显式运行 tests/ack-resize.sh"]
    fn live() {
        let sid = std::env::var("OPENSANDBOX_RESIZE_TEST_SID").unwrap();
        assert!(sid.starts_with("resize-"));
        let name = super::super::pod_name(&sid);
        let original = get(&name).unwrap();
        assert_eq!(
            original["metadata"]["uid"],
            std::env::var("OPENSANDBOX_RESIZE_TEST_UID").unwrap()
        );
        assert_eq!(original["metadata"]["labels"]["opensandbox.io/resize-test"], sid);
        let [before, target]: [Shape; 2] =
            serde_json::from_str(&std::env::var("OPENSANDBOX_RESIZE_TEST_SHAPES").unwrap()).unwrap();
        let mode = std::env::var("OPENSANDBOX_RESIZE_TEST_CASE").unwrap();
        if before.memory > target.memory {
            // 与生产入口使用同一缩容判定，样本取自刚刚写入测试数据的真实 cgroup。
            let sample = super::super::exec(&sid)
                .args(["cat", "/sys/fs/cgroup/memory.current"])
                .output()
                .unwrap();
            assert!(sample.status.success());
            let used = crate::model::Stats {
                shape: before,
                memory_bytes: std::str::from_utf8(&sample.stdout)
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap(),
                ..Default::default()
            };
            let fits = crate::disk::fits(before, target, &used);
            if mode == "protected" {
                assert!(used.memory_bytes > target.memory as u64 * crate::model::MIB);
                assert_eq!(fits.unwrap_err().code, 409);
                assert!(settled(&original, &resources(before)).unwrap());
                return;
            }
            fits.unwrap();
        }
        patch(&sid, before, target).unwrap();
        assert_eq!(patch(&sid, before, target).unwrap_err().code, 409);
        // 真实提交过期的资源版本，确认 APIServer 拒绝并发旧请求且新规格仍生效。
        assert!(submit(&name, &original, &resources(before)).is_err());
        let current = get(&name).unwrap();
        assert!(unchanged(&original, &current));
        assert_eq!(
            current["metadata"]["generation"],
            original["metadata"]["generation"].as_u64().unwrap() + 1
        );
        assert!(matches_limits(
            &current["spec"]["containers"][0]["resources"],
            &resources(target)
        ));
        assert!(settled(&current, &resources(target)).unwrap());
        if mode == "rollback" {
            // 后续工作盘步骤失败时也会走恢复路径。先验证过时的写入代次不能回滚。
            let new = resources(target);
            assert!(rollback(&name, &original, &original["metadata"]["generation"], &new).is_err());
            rollback(&name, &original, &current["metadata"]["generation"], &new).unwrap();
        }
    }
}
