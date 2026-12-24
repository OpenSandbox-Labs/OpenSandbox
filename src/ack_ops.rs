//! 运维台读取执行集群，Exporter 仅发布汇总。资源路径均由部署配置决定，绝不接受浏览器传入的命令、集群或命名空间。
use crate::{
    gateway::Call,
    model::{Fault, Result, now, safe_id},
    store::env_or,
};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::Mutex, time::timeout};

const CACHE_SECONDS: u64 = 10;
const MAX_SAMPLE_AGE: f64 = 120.;
const SELECTOR: &str = "?labelSelector=app.kubernetes.io%2Fname%3Dopensandbox-sandbox";
static CACHE: Mutex<Option<(Instant, V)>> = Mutex::const_new(None);
static METRICS: Mutex<Option<(Instant, String)>> = Mutex::const_new(None);

type Source = std::result::Result<Vec<V>, &'static str>;

async fn list(kubectl: &str, path: &str) -> Source {
    // 直接读固定 API，避免 kubectl 枚举其他资源。外层超时也覆盖进程卡住或凭据插件未退出。
    let mut cmd = Command::new(kubectl);
    cmd.args(["--request-timeout=6s", "get", "--raw", path])
        .kill_on_drop(true);
    let out = timeout(Duration::from_secs(8), cmd.output())
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "unavailable")?;
    // 错误正文可能带服务地址或认证信息。无论成功与否，原文都不进入响应、日志或缓存。
    if !out.status.success() {
        return Err(
            if String::from_utf8_lossy(&out.stderr).contains("Forbidden") {
                "forbidden"
            } else {
                "unavailable"
            },
        );
    }
    let mut body: V = serde_json::from_slice(&out.stdout).map_err(|_| "unavailable")?;
    match body["items"].take() {
        V::Array(rows) => Ok(rows),
        _ => Err("unavailable"),
    }
}

fn quantity(v: &V) -> Option<f64> {
    let raw = v.as_str()?;
    let suffixes = [
        ("Ki", 1024.),
        ("Mi", 1048576.),
        ("Gi", 1073741824.),
        ("Ti", 1099511627776.),
        ("Pi", 1125899906842624.),
        ("Ei", 1152921504606846976.),
        ("n", 1e-9),
        ("u", 1e-6),
        ("m", 1e-3),
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("E", 1e18),
    ];
    let (number, scale) = suffixes
        .into_iter()
        .find_map(|(unit, f)| raw.strip_suffix(unit).map(|s| (s, f)))
        .unwrap_or((raw, 1.));
    let n = number.parse::<f64>().ok()? * scale;
    (n.is_finite() && n >= 0.).then_some(n)
}

fn resources(v: &V) -> V {
    json!({"cpu":quantity(&v["cpu"]),"memoryBytes":quantity(&v["memory"])})
}

fn sum(containers: &[V], key: &str) -> V {
    let total = |field: &str| {
        if containers.is_empty() {
            return None;
        }
        containers
            .iter()
            .map(|c| {
                let source = if key == "usage" {
                    &c["usage"]
                } else {
                    &c["resources"][key]
                };
                quantity(&source[field])
            })
            .sum::<Option<f64>>()
    };
    json!({"cpu":total("cpu"),"memoryBytes":total("memory")})
}

fn timestamp(v: &V) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.timestamp_millis() as f64 / 1000.)
}

fn ready(row: &V) -> Option<bool> {
    let condition = row["status"]["conditions"]
        .as_array()?
        .iter()
        .find(|c| c["type"] == "Ready")?;
    match condition["status"].as_str()? {
        "True" => Some(true),
        "False" => Some(false),
        _ => None,
    }
}

fn by_name<'a>(source: &'a Source, ns: Option<&str>) -> HashMap<&'a str, &'a V> {
    source
        .iter()
        .flatten()
        .filter(|m| ns.is_none_or(|n| m["metadata"]["namespace"] == n))
        .filter_map(|m| Some((m["metadata"]["name"].as_str()?, m)))
        .collect()
}

fn sample<'a>(
    metrics: &HashMap<&str, &'a V>,
    name: &str,
    ts: f64,
    created: Option<f64>,
) -> (Option<f64>, Option<&'a V>) {
    let row = metrics.get(name).copied();
    let sampled = row.and_then(|m| timestamp(&m["timestamp"]));
    // 旧 Pod 重建后可能复用名称，不能把上一代采样套在当前会话上。
    let fresh = sampled.is_some_and(|t| {
        (-5.0..=MAX_SAMPLE_AGE).contains(&(ts - t)) && created.is_none_or(|c| t >= c)
    });
    (sampled, row.filter(|_| fresh))
}

fn nodes(rows: &Source, metrics: &Source, ts: f64) -> Option<Vec<V>> {
    let samples = by_name(metrics, None);
    Some(rows.as_ref().ok()?.iter().filter_map(|node|{
        let name=node["metadata"]["name"].as_str()?;
        let alloc=&node["status"]["allocatable"];
        let (sampled,metric)=sample(&samples,name,ts,timestamp(&node["metadata"]["creationTimestamp"]));
        let pressure:Vec<_>=node["status"]["conditions"].as_array().into_iter().flatten()
            .filter(|c|c["status"]=="True").filter_map(|c|c["type"].as_str())
            .filter(|kind|matches!(*kind,"MemoryPressure"|"DiskPressure"|"PIDPressure"|"NetworkUnavailable")).collect();
        Some(json!({"name":name,"ready":ready(node),"cordoned":node["spec"]["unschedulable"]==true,
            "dedicated":node["metadata"]["labels"]["opensandbox.io/runtime"]=="gvisor",
            "pressure":pressure,"allocatable":resources(alloc),"sampledAt":sampled,
            "usage":metric.map(|m|resources(&m["usage"]))}))
    }).collect())
}

fn container_states(status: &V) -> impl Iterator<Item = &V> {
    ["initContainerStatuses", "containerStatuses"]
        .into_iter()
        .flat_map(|key| status[key].as_array().into_iter().flatten())
}

fn pod_details(status: &V) -> V {
    // 调度器及运行时的自由文本可能包含仓库地址、命令和凭据，只投影已知枚举及数值。
    let scheduled = status["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["type"] == "PodScheduled");
    let condition = scheduled
        .and_then(|c| c["status"].as_str())
        .filter(|v| matches!(*v, "True" | "False" | "Unknown"));
    let reason = scheduled
        .and_then(|c| c["reason"].as_str())
        .filter(|v| matches!(*v, "Unschedulable" | "SchedulerError" | "SchedulingGated"));
    let mut containers = Vec::new();
    for key in ["initContainerStatuses", "containerStatuses"] {
        for c in status[key].as_array().into_iter().flatten() {
            let state = &c["state"];
            let current = ["running", "waiting", "terminated"]
                .into_iter()
                .find(|k| state[*k].is_object());
            // 已恢复的容器保留上次退出证据，不能把历史 OOM 当作当前故障。
            let exit = |t: &V| {
                t.is_object().then(|| {
                    json!({
                        "code":t["exitCode"].as_i64(), "oom":t["reason"]=="OOMKilled"
                    })
                })
            };
            containers.push(json!({"name":c["name"].as_str(),"init":key=="initContainerStatuses",
                "state":current,"restarts":c["restartCount"].as_u64(),
                "exit":exit(&state["terminated"]),"previousExit":exit(&c["lastState"]["terminated"])}));
        }
    }
    json!({"scheduled":condition,"reason":reason,"containers":containers})
}

fn diagnosis(status: &V) -> Option<&'static str> {
    // 调度消息和容器错误可能含节点、仓库地址或命令，服务端只返回固定故障分类。
    if status["conditions"].as_array().is_some_and(|conditions| {
        conditions.iter().any(|c| {
            c["type"] == "PodScheduled"
                && c["status"] == "False"
                && matches!(
                    c["reason"].as_str(),
                    Some("Unschedulable" | "SchedulerError")
                )
        })
    }) {
        return Some("scheduling");
    }
    if container_states(status).any(|c| c["state"]["terminated"]["reason"] == "OOMKilled") {
        return Some("oom");
    }
    for c in container_states(status) {
        let state = &c["state"];
        match state["waiting"]["reason"].as_str() {
            Some(
                "ErrImagePull"
                | "ImagePullBackOff"
                | "InvalidImageName"
                | "ErrImageNeverPull"
                | "ImageInspectError"
                | "RegistryUnavailable",
            ) => return Some("image"),
            Some(
                "CrashLoopBackOff"
                | "CreateContainerConfigError"
                | "CreateContainerError"
                | "RunContainerError"
                | "StartError"
                | "ContainerCannotRun",
            ) => return Some("container"),
            _ => {}
        }
        if state["terminated"]["exitCode"]
            .as_i64()
            .is_some_and(|v| v != 0)
        {
            return Some("container");
        }
    }
    None
}

fn pods(ns: &str, rows: &Source, metrics: &Source, ts: f64) -> Option<Vec<V>> {
    let samples = by_name(metrics, Some(ns));
    Some(rows.as_ref().ok()?.iter().filter_map(|pod|{
        let meta=&pod["metadata"];
        let labels=&meta["labels"];
        // 还要检查服务端返回的作用域。运维只接触此执行器沙箱的状态，不能透传完整 Pod 或任意标签。
        if meta["namespace"]!=ns||labels["app.kubernetes.io/name"]!="opensandbox-sandbox"{return None;}
        let name=meta["name"].as_str()?;
        let sid=labels["opensandbox.io/session"].as_str().filter(|s|safe_id(s));
        let created=timestamp(&meta["creationTimestamp"]);
        let (sampled,metric)=sample(&samples,name,ts,created);
        let containers=pod["spec"]["containers"].as_array().map(Vec::as_slice).unwrap_or_default();
        // 一个容器缺样就保留未知值，避免把不完整的总和描述为整个 Pod 的实际消耗。
        let usage=metric.and_then(|m|m["containers"].as_array()).filter(|items|{
            !containers.is_empty()&&containers.iter().all(|c|items.iter().any(|i|i["name"]==c["name"]))
        }).map(|items|sum(items,"usage"));
        let status=&pod["status"];
        // 沙箱代次来自控制器标签；Pod 的 metadata.generation 在原地变配时也会增长，两者不可混用。
        let generation=labels["opensandbox.io/generation"].as_str().and_then(|s|s.parse::<u64>().ok());
        let restarts=container_states(status).filter_map(|s|s["restartCount"].as_u64()).reduce(|a,b|a+b);
        Some(json!({"name":name,"node":pod["spec"]["nodeName"].as_str(),"sessionId":sid,
            "generation":generation,"podGeneration":meta["generation"].as_u64(),"diagnosis":diagnosis(status),"details":pod_details(status),
            "phase":status["phase"].as_str(),"ready":ready(pod),"terminating":!meta["deletionTimestamp"].is_null(),
            "createdAt":created,"restarts":restarts,"sampledAt":sampled,"usage":usage,
            "requests":sum(containers,"requests"),"limits":sum(containers,"limits")}))
    }).collect())
}

async fn collect(ns: &str) -> (V, HashSet<String>) {
    let kubectl = env_or("OPENSANDBOX_KUBECTL", "kubectl");
    let pod_path = format!("/api/v1/namespaces/{ns}/pods{SELECTOR}");
    let metric_path = format!("/apis/metrics.k8s.io/v1beta1/namespaces/{ns}/pods{SELECTOR}");
    let (all_nodes, all_pods, node_metrics, pod_metrics) = tokio::join!(
        list(&kubectl, "/api/v1/nodes"),
        list(&kubectl, &pod_path),
        list(&kubectl, "/apis/metrics.k8s.io/v1beta1/nodes"),
        list(&kubectl, &metric_path)
    );
    let ts = now();
    let status = |s: &Source| s.as_ref().err().copied().unwrap_or("ok");
    // 看板与运维台共用同一专用池口径。名称集合仅供内存关联，不进入时序库。
    let nodes = nodes(&all_nodes, &node_metrics, ts);
    let dedicated = nodes
        .iter()
        .flatten()
        .filter(|n| n["dedicated"] == true)
        .filter_map(|n| n["name"].as_str().map(str::to_owned))
        .collect();
    let data = json!({"enabled":true,"namespace":ns,"observedAt":ts,"cacheSeconds":CACHE_SECONDS,
        "sources":{"nodes":status(&all_nodes),"pods":status(&all_pods),
            "nodeMetrics":status(&node_metrics),"podMetrics":status(&pod_metrics)},
        "nodes":nodes,"pods":pods(ns,&all_pods,&pod_metrics,ts)});
    (data, dedicated)
}

fn total(rows: &[&V], group: &str, key: &str) -> Option<f64> {
    // 任一对象缺样时不发布部分总量，防止把断采画成水位下降。
    rows.iter().map(|r| r[group][key].as_f64()).sum()
}

fn usage_missing(row: &V) -> bool {
    row["usage"]["cpu"].is_null() || row["usage"]["memoryBytes"].is_null()
}

fn summarize(data: &V, dedicated: &HashSet<String>) -> String {
    let mut out = String::new();
    // 只从受控枚举构造标签。实例、节点、命名空间、地址及查询错误正文均不允许进入指标。
    for source in ["nodes", "pods", "nodeMetrics", "podMetrics"] {
        let ok = i32::from(data["sources"][source] == "ok");
        writeln!(out, "opensandbox_ack_query_success{{source=\"{source}\"}} {ok}").unwrap();
    }
    const RESOURCES: [(&str, &str, &str); 2] = [
        ("cpu", "cpu", "cpu_cores"),
        ("memory", "memoryBytes", "memory_bytes"),
    ];
    for runtime in ["all", "gvisor"] {
        let all = runtime == "all";
        if let Some(nodes) = data["nodes"].as_array() {
            let rows: Vec<_> = nodes
                .iter()
                .filter(|n| all || n["name"].as_str().is_some_and(|v| dedicated.contains(v)))
                .collect();
            for (state, count) in [
                ("total", rows.len()),
                ("ready", rows.iter().filter(|n| n["ready"] == true).count()),
                (
                    "schedulable",
                    rows.iter()
                        .filter(|n| n["ready"] == true && n["cordoned"] != true)
                        .count(),
                ),
                ("missing", rows.iter().filter(|n| usage_missing(n)).count()),
            ] {
                writeln!(
                    out,
                    "opensandbox_ack_nodes{{runtime=\"{runtime}\",state=\"{state}\"}} {count}"
                )
                .unwrap();
            }
            for (resource, key, unit) in RESOURCES {
                let capacity = total(&rows, "allocatable", key);
                let usage =
                    total(&rows, "usage", key).filter(|_| data["sources"]["nodeMetrics"] == "ok");
                for (kind, value) in [("allocatable", capacity), ("usage", usage)] {
                    if let Some(v) = value {
                        writeln!(
                            out,
                            "opensandbox_ack_node_{unit}{{runtime=\"{runtime}\",kind=\"{kind}\"}} {v}"
                        )
                        .unwrap();
                    }
                }
                if let (Some(used), Some(available)) = (usage, capacity.filter(|v| *v > 0.)) {
                    writeln!(out,"opensandbox_ack_node_utilization_ratio{{runtime=\"{runtime}\",resource=\"{resource}\"}} {}",used/available).unwrap();
                }
            }
        } else if !all {
            // 节点列表故障时仍可展示全群 Pod，无法判断是否落在专用池。
            continue;
        }
        let Some(pods) = data["pods"].as_array() else {
            continue;
        };
        let rows: Vec<_> = pods
            .iter()
            .filter(|p| all || p["node"].as_str().is_some_and(|v| dedicated.contains(v)))
            .collect();
        // Pending 计入申请需求，实耗只统计运行中 Pod。未调度的 Pod 尚无节点，不猜测池归属。
        let active: Vec<_> = rows
            .iter()
            .copied()
            .filter(|p| {
                p["terminating"] != true && (p["phase"] == "Running" || p["phase"] == "Pending")
            })
            .collect();
        let running: Vec<_> = active
            .iter()
            .copied()
            .filter(|p| p["phase"] == "Running")
            .collect();
        for (state, count) in [
            ("total", rows.len()),
            ("running", running.len()),
            ("pending", active.len() - running.len()),
            (
                "failed",
                rows.iter().filter(|p| p["phase"] == "Failed").count(),
            ),
            (
                "missing",
                running.iter().filter(|p| usage_missing(p)).count(),
            ),
        ] {
            writeln!(
                out,
                "opensandbox_ack_pods{{runtime=\"{runtime}\",state=\"{state}\"}} {count}"
            )
            .unwrap();
        }
        // 历史 Pod 删除后可回落，使用当前可见 Pod 的重启数，不能作为单调计数器求速率。
        let restarts: u64 = rows.iter().filter_map(|p| p["restarts"].as_u64()).sum();
        writeln!(
            out,
            "opensandbox_ack_pod_restarts{{runtime=\"{runtime}\"}} {restarts}"
        )
        .unwrap();
        for (resource, key, unit) in RESOURCES {
            let usage =
                total(&running, "usage", key).filter(|_| data["sources"]["podMetrics"] == "ok");
            for (kind, value) in [
                ("requests", total(&active, "requests", key)),
                ("limits", total(&active, "limits", key)),
                ("usage", usage),
            ] {
                if let Some(v) = value {
                    writeln!(
                        out,
                        "opensandbox_ack_pod_{unit}{{runtime=\"{runtime}\",kind=\"{kind}\"}} {v}"
                    )
                    .unwrap();
                }
            }
            if let (Some(used), Some(limit)) =
                (usage, total(&running, "limits", key).filter(|v| *v > 0.))
            {
                writeln!(out,"opensandbox_ack_pod_utilization_ratio{{runtime=\"{runtime}\",resource=\"{resource}\"}} {}",used/limit).unwrap();
            }
        }
    }
    out
}

pub async fn refresh_metrics() {
    loop {
        let text = match crate::pools::executor_namespace() {
            Ok(ns) => {
                let (data, dedicated) = collect(&ns).await;
                summarize(&data, &dedicated)
            }
            Err(_) => summarize(&V::Null, &HashSet::new()),
        };
        // 密集抓取只读同一份汇总。发生故障也等待下一轮，避免在 API Server 过载时加剧重试。
        *METRICS.lock().await = Some((Instant::now(), text));
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

pub async fn append_metrics(out: &mut String) {
    let enabled = crate::ack::enabled();
    writeln!(out, "opensandbox_ack_enabled {}", i32::from(enabled)).unwrap();
    if enabled
        && let Some((at, text)) = &*METRICS.lock().await
        && at.elapsed() < Duration::from_secs(60)
    {
        out.push_str(text);
    }
}

pub async fn snapshot(c: &Call) -> Result<V> {
    if !c.user.admin() {
        return Err(Fault::denied());
    }
    if !crate::ack::enabled() {
        return Ok(json!({"enabled":false}));
    }
    let ns = crate::pools::executor_namespace()?;
    // 一个 API 进程只绑定一个执行集群。并发刷新合并为一次查询，失败也缓存，防止集群故障时放大流量。
    let mut cache = CACHE.lock().await;
    if let Some((at, data)) = &*cache
        && at.elapsed() < Duration::from_secs(CACHE_SECONDS)
    {
        return Ok(data.clone());
    }
    let (mut data, _) = collect(&ns).await;
    if let Some(pods) = data["pods"].as_array_mut().filter(|ps| !ps.is_empty()) {
        let ids: Vec<_> = pods
            .iter()
            .filter_map(|p| p["sessionId"].as_str())
            .collect();
        let states: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
            "SELECT id,state FROM sessions WHERE id=ANY($1) AND state<>'deleted'",
        )
        .bind(ids)
        .fetch_all(&c.st.db)
        .await?
        .into_iter()
        .collect();
        for pod in pods {
            pod["sessionState"] = json!(pod["sessionId"].as_str().and_then(|id| states.get(id)));
        }
    }
    *cache = Some((Instant::now(), data.clone()));
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_age_and_source_failures() {
        let rows = Ok(vec![json!({"metadata":{"name":"n"},"status":{
            "allocatable":{"cpu":"1500m","memory":"1Gi"},
            "conditions":[{"type":"Ready","status":"True"},{"type":"DiskPressure","status":"True"}]}})]);
        let metrics = Ok(vec![
            json!({"metadata":{"name":"n"},"timestamp":"1970-01-01T00:01:40Z",
            "usage":{"cpu":"200000000n","memory":"512Ki"}}),
        ]);
        let v = &nodes(&rows, &metrics, 110.).unwrap()[0];
        assert_eq!(
            v["allocatable"],
            json!({"cpu":1.5,"memoryBytes":1073741824.0})
        );
        assert_eq!(v["usage"], json!({"cpu":0.2,"memoryBytes":524288.0}));
        assert_eq!(v["pressure"], json!(["DiskPressure"]));
        assert!(nodes(&rows, &metrics, 221.).unwrap()[0]["usage"].is_null());
        assert!(nodes(&rows, &Err("forbidden"), 110.).unwrap()[0]["usage"].is_null());
        assert!(nodes(&Err("timeout"), &metrics, 110.).is_none());
        assert!(quantity(&json!("bad")).is_none());
    }

    #[test]
    fn sandbox_projection_omits_private_data_and_partial_samples() {
        let pod = json!({"metadata":{"name":"p","namespace":"demo","creationTimestamp":"1970-01-01T00:00:30Z",
            "labels":{"app.kubernetes.io/name":"opensandbox-sandbox","opensandbox.io/session":"s-1","other":"private-field"}},
            "spec":{"nodeName":"n","containers":[{"name":"app","env":[{"value":"private-field"}]},{"name":"sidecar"}]},
            "status":{"phase":"Running","message":"private-field"}});
        let mut outside = pod.clone();
        outside["metadata"]["namespace"] = json!("outside");
        let mut unrelated = pod.clone();
        unrelated["metadata"]["labels"]["app.kubernetes.io/name"] = json!("other");
        let rows = Ok(vec![pod, outside, unrelated]);
        let mut metric = json!({"metadata":{"name":"p","namespace":"demo"},"timestamp":"1970-01-01T00:01:40Z",
            "containers":[{"name":"app","usage":{"cpu":"0","memory":"16Mi"}},{"name":"sidecar","usage":{"cpu":"25m","memory":"1Mi"}}]});
        let view = |m: &V| pods("demo", &rows, &Ok(vec![m.clone()]), 110.).unwrap();
        let result = view(&metric);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["sessionId"], "s-1");
        assert_eq!(
            result[0]["usage"],
            json!({"cpu":0.025,"memoryBytes":17825792.0})
        );
        assert!(!result[0].to_string().contains("private-field"));
        metric["timestamp"] = json!("1970-01-01T00:00:25Z");
        assert!(view(&metric)[0]["usage"].is_null());
        metric["timestamp"] = json!("1970-01-01T00:01:40Z");
        metric["containers"].as_array_mut().unwrap().pop();
        assert!(view(&metric)[0]["usage"].is_null());
    }

    #[test]
    fn diagnosis_only_discloses_failure_categories() {
        let mut pod = json!({"metadata":{"name":"p","namespace":"demo","generation":3,
            "labels":{"app.kubernetes.io/name":"opensandbox-sandbox","opensandbox.io/generation":"7"}},
            "status":{"phase":"Pending","conditions":[{"type":"PodScheduled","status":"False","reason":"Unschedulable","message":"private"}],
                "initContainerStatuses":[{"restartCount":1}],
                "containerStatuses":[{"restartCount":2,"state":{"waiting":{"reason":"ImagePullBackOff","message":"private"}}}]}});
        let row = |p: &V| {
            pods("demo", &Ok(vec![p.clone()]), &Ok(vec![]), 0.)
                .unwrap()
                .remove(0)
        };
        let data = row(&pod);
        assert_eq!(data["generation"], 7);
        assert_eq!(data["podGeneration"], 3);
        assert_eq!(data["restarts"], 3);
        assert_eq!(data["diagnosis"], "scheduling");
        assert_eq!(data["details"]["scheduled"], "False");
        assert_eq!(data["details"]["reason"], "Unschedulable");
        assert_eq!(data["details"]["containers"][0]["init"], true);
        assert!(!data.to_string().contains("private"));
        pod["status"]["conditions"] = json!([]);
        assert_eq!(row(&pod)["diagnosis"], "image");
        pod["status"]["containerStatuses"][0]["state"] = json!({"terminated":{"exitCode":137}});
        assert_eq!(row(&pod)["diagnosis"], "container");
        pod["status"]["containerStatuses"][0]["state"] =
            json!({"waiting":{"reason":"ContainerCreating"}});
        assert!(row(&pod)["diagnosis"].is_null());
        pod["status"]["conditions"] =
            json!([{"type":"PodScheduled","status":"private","reason":"private"}]);
        let killed =
            json!({"terminated":{"exitCode":137,"reason":"OOMKilled","message":"private"}});
        pod["status"]["containerStatuses"][0]["state"] = killed.clone();
        assert_eq!(row(&pod)["diagnosis"], "oom");
        pod["status"]["containerStatuses"][0]["lastState"] = killed;
        pod["status"]["containerStatuses"][0]["state"] = json!({"running":{}});
        let recovered = row(&pod);
        assert!(recovered["diagnosis"].is_null());
        assert!(!recovered.to_string().contains("private"));
        let c = &recovered["details"]["containers"][1];
        assert_eq!(c["state"], "running");
        assert_eq!(c["restarts"], 2);
        assert!(c["exit"].is_null());
        assert_eq!(c["previousExit"], json!({"code":137,"oom":true}));
    }

    #[test]
    fn runtime_pool_metrics_use_bound_nodes_and_complete_samples() {
        let dedicated = HashSet::from(["private-runtime".to_owned()]);
        let mut data = json!({
            "sources":{"nodes":"ok","pods":"ok","nodeMetrics":"ok","podMetrics":"ok"},
            "nodes":[
                {"name":"private-runtime","ready":true,"cordoned":true,
                    "allocatable":{"cpu":8,"memoryBytes":100},"usage":{"cpu":2,"memoryBytes":50}},
                {"name":"private-other","ready":true,
                    "allocatable":{"cpu":2,"memoryBytes":300},"usage":{"cpu":1,"memoryBytes":50}}],
            "pods":[
                {"name":"private-pod","node":"private-runtime","phase":"Running","restarts":2,
                    "sessionId":"private-session","requests":{"cpu":1,"memoryBytes":30},
                    "limits":{"cpu":2,"memoryBytes":50},"usage":{"cpu":0.5,"memoryBytes":20}},
                {"phase":"Pending","requests":{"cpu":2,"memoryBytes":10},"limits":{"cpu":4,"memoryBytes":20}},
                {"node":"private-other","phase":"Failed","restarts":1}]
        });
        let output = summarize(&data, &dedicated);
        assert!(!output.contains("private-"));
        for line in [
            r#"opensandbox_ack_nodes{runtime="gvisor",state="schedulable"} 0"#,
            r#"opensandbox_ack_nodes{runtime="all",state="ready"} 2"#,
            r#"opensandbox_ack_node_utilization_ratio{runtime="gvisor",resource="cpu"} 0.25"#,
            r#"opensandbox_ack_node_utilization_ratio{runtime="all",resource="cpu"} 0.3"#,
            r#"opensandbox_ack_pods{runtime="gvisor",state="total"} 1"#,
            r#"opensandbox_ack_pods{runtime="all",state="pending"} 1"#,
            r#"opensandbox_ack_pod_restarts{runtime="gvisor"} 2"#,
            r#"opensandbox_ack_pod_cpu_cores{runtime="all",kind="requests"} 3"#,
            r#"opensandbox_ack_pod_cpu_cores{runtime="gvisor",kind="limits"} 2"#,
            r#"opensandbox_ack_pod_utilization_ratio{runtime="all",resource="memory"} 0.4"#,
        ] {
            assert!(output.lines().any(|r| r == line), "{line}");
        }
        data["nodes"][1]["usage"] = V::Null;
        let missing = summarize(&data, &dedicated);
        assert!(!missing.contains(r#"opensandbox_ack_node_utilization_ratio{runtime="all""#));
        assert!(missing.contains(r#"opensandbox_ack_node_utilization_ratio{runtime="gvisor""#));
        data["nodes"] = V::Null;
        data["sources"]["nodes"] = json!("forbidden");
        let failed = summarize(&data, &dedicated);
        assert!(failed.contains(r#"opensandbox_ack_query_success{source="nodes"} 0"#));
        assert!(failed.contains("opensandbox_ack_pods"));
        assert!(!failed.contains("opensandbox_ack_nodes") && !failed.contains("gvisor"));
    }

    #[tokio::test]
    #[ignore = "仅在已授权的 Kubernetes 测试环境执行只读查询"]
    async fn live_metrics() {
        assert!(env_or("OPENSANDBOX_EXECUTOR", "") == "kubernetes");
        let ns = env_or("OPENSANDBOX_K8S_NAMESPACE", "");
        assert!(safe_id(&ns));
        let (data, _) = collect(&ns).await;
        assert!(
            data["sources"]
                .as_object()
                .unwrap()
                .values()
                .all(|s| s == "ok")
        );
        let nodes = data["nodes"].as_array().unwrap();
        let sampled = nodes
            .iter()
            .filter(|n| n["usage"]["cpu"].is_number() && n["usage"]["memoryBytes"].is_number())
            .count();
        assert!(sampled > 0);
        println!(
            "已读取节点 {}，有采样 {}，沙箱 Pod {}",
            nodes.len(),
            sampled,
            data["pods"].as_array().unwrap().len()
        );
    }
}
