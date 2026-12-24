//! 仅 Worker 可信配置可选定出口。用户只提供结构化公网端点，不能提交命令或防火墙表达式。
use super::*;
use std::net::Ipv4Addr;

fn helper(action: &str, name: &str) -> Command {
    let mut cmd = Command::new("/bin/bash");
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .args([
            "-c",
            include_str!("transparent.sh"),
            "transparent",
            action,
            name,
        ]);
    cmd
}

fn public(ip: Ipv4Addr) -> Result<Ipv4Addr> {
    if ip.is_loopback() || !crate::outbound::public_ipv4(ip) {
        return Err(Fault::bad("透明出口仅支持公网 IPv4"));
    }
    Ok(ip)
}

fn name(bundle: &Path) -> String {
    format!(
        "osb{}",
        &digest(bundle.as_os_str().as_encoded_bytes())[..12]
    )
}

pub(super) fn attach(bundle: &Path, net: &V, spec: &mut V) -> Result<()> {
    let Some(policy) = net.get("transparent") else {
        return Ok(());
    };
    if crate::ack::inside()
        || crate::ack::enabled()
        || (net["_proxy"] == true && policy["proxy"] != true)
        || std::env::var("OPENSANDBOX_TRANSPARENT").as_deref() != Ok("1")
    {
        return Err(Fault::bad("该运行环境不支持透明网络"));
    }
    let id = name(bundle);
    let (mut cmd, resolver) = command(bundle, "up", policy)?;
    let path = bundle.join("resolv.conf");
    fs::write(&path, resolver)?;
    // 客体以普通用户访问只读解析配置，宿主默认 umask 为 077。
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    spec["mounts"].as_array_mut().unwrap().push(json!({"destination":"/etc/resolv.conf","type":"bind","source":path,"options":["bind","ro","nodev","nosuid","noexec"]}));
    spec["linux"]["namespaces"][4]["path"] = json!(format!("/run/netns/{id}"));
    if !cmd.status()?.success() {
        return Err(Fault::worker("节点无法建立隔离网络"));
    }
    Ok(())
}

pub(super) fn detach(bundle: &Path) -> Result<()> {
    let marker = bundle.join("netns-owned");
    if marker.try_exists()? {
        if !helper("down", &name(bundle))
            .arg(&marker)
            .status()?
            .success()
        {
            return Err(Fault::worker("隔离网络回收失败"));
        }
        fs::remove_file(marker)?;
    }
    Ok(())
}

fn command(bundle: &Path, action: &str, policy: &V) -> Result<(Command, String)> {
    let id = name(bundle);
    let mut cmd = helper(action, &id);
    cmd.arg(bundle.join("netns-owned"));
    cmd.arg(
        if std::env::var("OPENSANDBOX_DOCKER_FORWARD").as_deref() == Ok("1") {
            "1"
        } else {
            "0"
        },
    );
    cmd.arg(std::env::var("OPENSANDBOX_UPLINK").map_err(|_| Fault::worker("节点未指定出口网卡"))?);
    for key in [
        "uploadBytesPerSecond",
        "downloadBytesPerSecond",
        "maxConnections",
        "newConnectionsPerSecond",
    ] {
        cmd.arg(policy[key].as_u64().unwrap_or_default().to_string());
    }
    let zones = policy["dnsZones"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    cmd.arg(policy["dns"].as_str().unwrap_or("-"))
        .arg(zones.len().to_string());
    for zone in zones {
        cmd.arg(zone.as_str().ok_or_else(|| Fault::bad("无效 DNS 域名"))?);
    }
    for proto in ["tcp", "udp"] {
        for item in policy[proto].as_array().into_iter().flatten() {
            let (addr, port) = item
                .as_str()
                .and_then(crate::outbound::policy::endpoint)
                .ok_or_else(|| Fault::bad("无效透明出口端点"))?;
            cmd.arg(format!("{proto}:{addr}:{port}"));
        }
    }
    let mut resolver = String::new();
    if let Some(value) = policy.get("dns") {
        let ip = public(
            value
                .as_str()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| Fault::bad("无效 DNS 地址"))?,
        )?;
        if zones.is_empty() {
            cmd.args([format!("tcp:{ip}:53"), format!("udp:{ip}:53")]);
        }
        resolver = format!("nameserver {ip}\n");
    }
    Ok((cmd, resolver))
}
impl Engine {
    pub(crate) fn native_update(&self, sid: &str, policy: &V) -> Result<()> {
        if !command(&self.bundle(sid), "update", policy)?
            .0
            .status()?
            .success()
        {
            return Err(Fault::worker("原生出口更新失败"));
        }
        Ok(())
    }
    pub(crate) fn native_counters(&self, sid: &str) -> Result<V> {
        let bundle = self.bundle(sid);
        let output = helper("audit", &name(&bundle))
            .arg(bundle.join("netns-owned"))
            .output()?;
        if !output.status.success() {
            return Err(Fault::worker("原生出口计数读取失败"));
        }
        let raw: V = serde_json::from_slice(&output.stdout)?;
        let mut result = json!({});
        // 只导出带固定标签的计数，不把节点拓扑或过滤表达式暴露给租户。
        for item in raw["nftables"].as_array().into_iter().flatten() {
            let rule = &item["rule"];
            if let Some(label) = rule["comment"].as_str() {
                for expr in rule["expr"].as_array().into_iter().flatten() {
                    if let Some(count) = expr.get("counter") {
                        result[label] = count.clone();
                    }
                }
            }
        }
        Ok(result)
    }
}
