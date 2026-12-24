//! 仅 Worker 可信配置可选定出口。用户只提供结构化公网端点，不能提交命令或防火墙表达式。
use super::*;
use std::net::{Ipv4Addr, SocketAddrV4};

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
        || net["_proxy"] == true
        || std::env::var("OPENSANDBOX_TRANSPARENT").as_deref() != Ok("1")
    {
        return Err(Fault::bad("该运行环境不支持透明网络"));
    }
    let id = name(bundle);
    let mut cmd = helper("up", &id);
    cmd.arg(bundle.join("netns-owned"));
    cmd.arg(
        if std::env::var("OPENSANDBOX_DOCKER_FORWARD").as_deref() == Ok("1") {
            "1"
        } else {
            "0"
        },
    );
    cmd.arg(std::env::var("OPENSANDBOX_UPLINK").map_err(|_| Fault::worker("节点未指定出口网卡"))?);
    for proto in ["tcp", "udp"] {
        for item in policy[proto].as_array().into_iter().flatten() {
            let addr = item
                .as_str()
                .and_then(|v| v.parse::<SocketAddrV4>().ok())
                .filter(|v| !matches!(v.port(), 0 | 53))
                .ok_or_else(|| Fault::bad("无效透明出口端点"))?;
            public(*addr.ip())?;
            cmd.arg(format!("{proto}:{addr}"));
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
        cmd.args([format!("tcp:{ip}:53"), format!("udp:{ip}:53")]);
        resolver = format!("nameserver {ip}\n");
    }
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
