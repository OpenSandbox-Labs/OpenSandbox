//! 只在沙箱内部启动镜像进程。管理 RPC 仍由 PID 1 负责。
use serde_json::Value;
use std::{
    env, fs, io,
    process::{Command, Stdio},
};

fn launch(config: &Value) -> io::Result<()> {
    // 初始线程启动，早于解释器与 RPC 线程。租户传入的显式变量优先。
    for var in config["Env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let Some((key, value)) = var.split_once('=') else {
            continue;
        };
        if key.is_empty() || var.contains('\0') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if env::var_os(key).is_none()
            || (key == "PATH" && env::var(key).as_deref() == Ok("/usr/bin:/bin"))
        {
            env::set_var(key, value);
        }
    }
    // 只追加独立的辅助模块目录。原镜像中的 Python、虚拟环境和用户 PYTHONPATH 仍优先。
    if std::path::Path::new("/.opensandbox/helpers/opensandbox_memory.py").is_file() {
        let mut path = env::var_os("PYTHONPATH").unwrap_or_default();
        if !path.is_empty() {
            path.push(":");
        }
        path.push("/.opensandbox/helpers");
        env::set_var("PYTHONPATH", path);
    }
    let mut argv = ["Entrypoint", "Cmd"]
        .into_iter()
        .filter_map(|key| config[key].as_array())
        .flatten()
        .filter_map(Value::as_str);
    if let Some(program) = argv.next() {
        let cwd = config["WorkingDir"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("/");
        let mut child = Command::new(program)
            .args(argv)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .spawn()?;
        // 一次性入口退出不终止沙箱，长驻入口与沙箱共享生命周期。
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    Ok(())
}

pub(super) fn start() -> io::Result<()> {
    let data = match fs::read("/.opensandbox/launch.json") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        data => data?,
    };
    launch(&serde_json::from_slice(&data)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entrypoint_receives_literal_argv_and_image_env() {
        let path = env::temp_dir().join(format!("guest-entry-{}", std::process::id()));
        launch(&json!({"Env":["OCI_TEST_VALUE=hello world"],"WorkingDir":"/",
            "Entrypoint":["/bin/sh","-c"],"Cmd":["printf '%s' \"$OCI_TEST_VALUE:$1:$PWD\" > \"$2\"","test","$(id)",path]})).unwrap();
        for _ in 0..100 {
            if fs::read_to_string(&path).is_ok_and(|s| s == "hello world:$(id):/") {
                fs::remove_file(path).unwrap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("镜像入口未按 argv 启动");
    }
}
