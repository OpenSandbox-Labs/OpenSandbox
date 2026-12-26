//! Registry 引用在受理时规范化，在实际下载时按 Worker 的授权重新检查。
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn valid_host(host: &str) -> bool {
    let name = match host.split_once(':') {
        Some((name, port))
            if port
                .parse::<u16>()
                .is_ok_and(|v| v > 0 && port == v.to_string()) =>
        {
            name
        }
        Some(_) => return false,
        None => host,
    };
    host.len() <= 255
        && name.split('.').all(|s| {
            (1..=63).contains(&s.len())
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

pub fn registries() -> Vec<String> {
    let mut list: Vec<_> = env::var("OPENSANDBOX_REGISTRIES")
        .unwrap_or_else(|_| "docker.io,ghcr.io".into())
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| valid_host(s))
        .collect();
    list.sort();
    list.dedup();
    list
}

fn pin(value: &str) -> Result<()> {
    ensure!(
        value.strip_prefix("sha256:").is_some_and(|s| s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))),
        "无效的 SHA256 镜像摘要"
    );
    Ok(())
}

pub fn parse(raw: &str) -> Result<(String, String)> {
    let raw = raw.strip_prefix("docker://").unwrap_or(raw);
    ensure!(raw.len() <= 512 && raw.is_ascii(), "无效的镜像引用");
    let (host, rest) = match raw.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => (host, rest),
        _ => ("docker.io", raw),
    };
    let host = host.to_ascii_lowercase();
    ensure!(valid_host(&host), "无效仓库主机");
    let (repo, suffix) = if let Some((repo, digest)) = rest.split_once('@') {
        pin(digest)?;
        (repo, format!("@{digest}"))
    } else {
        let (repo, tag) = rest.rsplit_once(':').unwrap_or((rest, "latest"));
        ensure!(
            (1..=128).contains(&tag.len())
                && !tag.starts_with(['.', '-'])
                && tag
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            "无效镜像标签"
        );
        (repo, format!(":{tag}"))
    };
    ensure!(
        repo.split('/').all(|part| {
            let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
            !part.is_empty()
                && alnum(part.as_bytes()[0])
                && alnum(part.as_bytes()[part.len() - 1])
                && part.bytes().all(|c| alnum(c) || b"._-".contains(&c))
        }),
        "无效镜像路径"
    );
    let namespace = if host == "docker.io" && !repo.contains('/') {
        "library/"
    } else {
        ""
    };
    let name = format!("{host}/{namespace}{repo}");
    ensure!(name.len() <= 255, "镜像路径过长");
    Ok((host, format!("{name}{suffix}")))
}

type Auth<'a> = Option<(&'a str, &'a str)>;

// 只挂入本次任务的输入和输出。清空 HOME、镜像重写和宿主认证，禁止把凭据放进参数或日志。
// 导入本地归档时额外隔离网络，不接触 Docker socket 或执行镜像命令。
fn skopeo(
    source: &str,
    credentials: Auth<'_>,
    archive: Option<&Path>,
    dest: Option<&Path>,
) -> Result<Vec<u8>> {
    let work = tempfile::tempdir()?;
    let mut cmd = Command::new("/usr/bin/timeout");
    cmd.env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/tmp")
        .args([
            "-k",
            "5",
            "300",
            "/usr/bin/bwrap",
            "--die-with-parent",
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--uid",
            "65534",
            "--gid",
            "65534",
            "--cap-drop",
            "ALL",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
        ])
        .args(["--bind"])
        .arg(work.path())
        .arg("/tmp");
    for file in [
        "/usr/bin/skopeo",
        "/usr/lib",
        "/usr/lib64",
        "/etc/containers/policy.json",
    ] {
        if Path::new(file).exists() {
            cmd.args(["--ro-bind", file, file]);
        }
    }
    if let Some(path) = archive {
        cmd.args(["--unshare-net", "--ro-bind"])
            .arg(path)
            .arg("/archive.tar");
    } else {
        // 只挂载目标仓库的公开 CA，不能暴露宿主的客户端私钥。
        let host = source.split('/').next().unwrap();
        let ca = format!("/etc/containers/certs.d/{host}/ca.crt");
        if Path::new(&ca).is_file() {
            cmd.args(["--ro-bind", &ca, &ca]);
        }
        for file in ["/etc/resolv.conf", "/etc/ssl/certs"] {
            cmd.args(["--ro-bind", file, file]);
        }
    }
    if let Some(dest) = dest {
        fs::create_dir(dest)?;
        cmd.arg("--bind").arg(dest).arg("/result");
    }
    cmd.args([
        "--chdir",
        "/tmp",
        "/usr/bin/skopeo",
        "--override-os",
        "linux",
        "--command-timeout=270s",
    ]);
    if dest.is_some() {
        cmd.args([
            "copy",
            "--quiet",
            "--format",
            "oci",
            "--src-tls-verify=true",
        ]);
    } else {
        cmd.args(["inspect", "--raw", "--tls-verify=true"]);
    }
    if let Some((user, password)) = credentials {
        ensure!(
            !user.is_empty() && !user.contains(':') && !password.is_empty(),
            "无效仓库凭据"
        );
        let host = source.split('/').next().unwrap();
        let data = json!({"auths":{(host):{"auth":STANDARD.encode(format!("{user}:{password}"))}}});
        fs::write(work.path().join("auth.json"), serde_json::to_vec(&data)?)?;
        cmd.arg(if dest.is_some() {
            "--src-authfile"
        } else {
            "--authfile"
        })
        .arg("/tmp/auth.json");
    } else {
        cmd.arg(if dest.is_some() {
            "--src-no-creds"
        } else {
            "--no-creds"
        });
    }
    if archive.is_some() {
        cmd.arg("docker-archive:/archive.tar");
    } else {
        cmd.arg(format!("docker://{source}"));
    }
    if dest.is_some() {
        cmd.arg("oci:/result:runtime");
    }
    let out = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output()?;
    ensure!(
        out.status.success(),
        "拉取镜像失败，请检查仓库权限、镜像版本及平台"
    );
    Ok(out.stdout)
}

fn allowed(raw: &str) -> Result<String> {
    // Worker 领取时已按工作区最新策略检查主机，再次解析以固定规范化引用。
    let (_, source) = parse(raw)?;
    Ok(source)
}

fn inspect(source: &str, auth: Auth<'_>) -> Result<(String, Value)> {
    let bytes = skopeo(source, auth, None, None)?;
    let digest = format!("sha256:{}", crate::model::digest(&bytes));
    if let Some((_, expected)) = source.split_once('@') {
        ensure!(digest == expected, "仓库返回的镜像摘要不一致");
    }
    let manifest: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        manifest["schemaVersion"] == 2,
        "仅支持 OCI 或 Docker v2 清单"
    );
    Ok((digest, manifest))
}

pub fn resolve(raw: &str, auth: Auth<'_>) -> Result<String> {
    Ok(inspect(&allowed(raw)?, auth)?.0)
}

pub fn pull(raw: &str, digest: &str, auth: Auth<'_>, dest: &Path, reserve: u64) -> Result<()> {
    pin(digest)?;
    let source = allowed(raw)?;
    let repo = if let Some((repo, expected)) = source.split_once('@') {
        ensure!(expected == digest, "固定摘要不一致");
        repo
    } else {
        source.rsplit_once(':').unwrap().0
    };
    // 从已锁定的索引挑选宿主平台，再锁定子清单。拉取期间不再读取可变标签。
    let mut pinned = format!("{repo}@{digest}");
    let (_, mut manifest) = inspect(&pinned, auth)?;
    if let Some(items) = manifest["manifests"].as_array() {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "amd64"
        };
        let entry = items
            .iter()
            .find(|d| d["platform"]["os"] == "linux" && d["platform"]["architecture"] == arch)
            .context("镜像缺少目标平台")?;
        let child = entry["digest"].as_str().context("无效的子清单")?;
        pin(child)?;
        pinned = format!("{repo}@{child}");
        manifest = inspect(&pinned, auth)?.1;
    }
    let layers = manifest["layers"].as_array().context("缺少镜像层")?;
    ensure!(
        layers
            .iter()
            .chain([&manifest["config"]])
            .all(|d| d.get("urls").is_none() && d.get("data").is_none()),
        "不支持外部或内嵌镜像层"
    );
    // 在下载前按平台清单核对压缩层和配置总量，避免拉取时侵占节点预留空间。
    let bytes = layers
        .iter()
        .chain([&manifest["config"]])
        .try_fold(reserve, |sum, d| sum.checked_add(d["size"].as_u64()?))
        .context("镜像层大小无效")?;
    ensure!(
        crate::disk::space(dest.parent().unwrap())?.1 >= bytes,
        "节点剩余空间不足"
    );
    skopeo(&pinned, auth, None, Some(dest))?;
    Ok(())
}

pub fn archive(src: &Path, dest: &Path) -> Result<()> {
    ensure!(src.symlink_metadata()?.is_file(), "无效镜像归档");
    skopeo("", None, Some(src), Some(dest))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn references() {
        assert_eq!(
            parse("python:3.12-slim").unwrap().1,
            "docker.io/library/python:3.12-slim"
        );
        assert_eq!(
            parse("docker://team/demo").unwrap().1,
            "docker.io/team/demo:latest"
        );
        assert_eq!(
            parse("host.example:5000/a/b:TAG").unwrap().0,
            "host.example:5000"
        );
        let digest = format!("ghcr.io/org/app@sha256:{}", "a".repeat(64));
        assert_eq!(parse(&digest).unwrap().1, digest);
        for raw in [
            "",
            "https://host/repo",
            "evil@docker.io/a",
            "x:0/a",
            "org/../path",
            "x:y/z",
            "a@sha256:bad",
            "a:-option",
            "docker.io/:tag",
            "a\nb",
            "-x",
        ] {
            assert!(parse(raw).is_err(), "{raw}");
        }
    }
}
