use super::{disk, engine::Engine, model::*, store::scope};
use serde_json::{Value as V, json};

struct Fixture(Engine, Session);
impl Drop for Fixture {
    fn drop(&mut self) {
        let id = &self.1.id;
        if self.0.delete(id).is_ok() {
            let _ = disk::remove(&self.0.bundle(id));
        }
    }
}
impl Fixture {
    fn new() -> Result<Self> {
        assert!(
            scope().starts_with("opensandbox_test_"),
            "仅在独立 test 命名空间启动测试实例"
        );
        let e = Engine::new()?;
        let cfg = Config {
            autoscaling: None,
            browser: false,
            exclusive: String::new(),
            trial: false,
            keep_workspace: false,
            warm: None,
            artifact: None,
            hooks: Default::default(),
            desktop: false,
            shape: Shape::default(),
            template: "base".into(),
            title: "base".into(),
            edition: "flash".into(),
            image: e.image.clone(),
            timeout: 60,
            max_life: 0,
            renew_after_call: 0,
            idle: 10,
            light_idle: 0,
            retention: 300,
            auto_pause: true,
            auto_wake: true,
            protect_background: true,
            meta: Default::default(),
            env_owner: String::new(),
            env: [("TOOL_NAME".to_string(), "opensandbox".to_string())].into(),
            mounts: vec![],
            start: String::new(),
            ready: String::new(),
            source: None,
            network: V::Null,
            build: String::new(),
            pool: None,
        };
        Ok(Self(e, Session::new(&User::default(), "test".into(), cfg)))
    }
    fn cell(&self, code: &str) -> Result<V> {
        let data = self
            .0
            .rpc(&self.1.id, &json!({"op":"code","seconds":5,"code":code}))?;
        let e = data["events"]
            .as_array()
            .and_then(|r| r.last())
            .unwrap_or(&V::Null);
        assert_eq!(e["type"], "result", "{data}");
        Ok(e["text"].clone())
    }
}
#[test]
fn desktop_isolated_x11() -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    let mut f = Fixture::new()?;
    let e = &f.0;
    if !std::path::Path::new(".cache/desktop")
        .join(&e.image)
        .is_file()
    {
        eprintln!("SKIP 未构建桌面镜像");
        return Ok(());
    }
    let t = crate::desktop::template();
    let sid = &f.1.id;
    f.1.cfg.desktop = true;
    f.1.cfg.image = crate::desktop::image_for(&e.image).expect("桌面签名视图不可用");
    f.1.cfg.start = t["startCommand"].as_str().unwrap().to_owned();
    f.1.cfg.ready = t["readyCommand"].as_str().unwrap().to_owned();
    e.start(&f.1)?;
    let command = |code: &str| -> Result<String> {
        let r = e.rpc(
            sid,
            &json!({"op":"command","argv":["/bin/sh","-c",code],"seconds":5}),
        )?;
        let output = B64.decode(r["stdout"].as_str().unwrap()).unwrap();
        Ok(String::from_utf8_lossy(&output).into_owned())
    };
    let script = "export DISPLAY=:9; id; cat file; xdotool getdisplaygeometry";
    command("echo initial >file")?;
    let action = |mut v: V| -> Result<V> {
        v["op"] = json!("desktop");
        let reply = e.rpc(sid, &v)?;
        assert!(reply["error"].is_null(), "{reply}");
        Ok(reply)
    };
    let window = action(json!({"action":"open","path":"/home/user/file"}))?;
    let before = action(json!({"action":"screen"}))?;
    assert_eq!(before["windows"], json!([window["window"]]));
    action(json!({"action":"click","x":280,"y":155}))?;
    action(json!({"action":"key","key":"ctrl+a"}))?;
    action(json!({"action":"type","text":"hello from X11"}))?;
    // 捕获点刻意放在第一次保存之前，验证窗口缓冲区随进程恢复。
    e.checkpoint(&f.1)?;
    e.restore(&f.1, &e.snapshot(sid), sid, 0)?;
    let after = action(json!({"action":"screen"}))?;
    assert_eq!(after["windows"], before["windows"]);
    assert!(after["image"] != before["image"]);
    assert_eq!(command("cat file")?, "initial\n");
    action(json!({"action":"key","key":"ctrl+s"}))?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let reply = command(script)?;
    assert!(reply.contains("960 600"));
    assert!(reply.contains("uid=1000"));
    assert!(reply.contains("hello from X11"));
    Ok(())
}

#[tokio::test]
async fn guest_stdio_survives_lifecycle() -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    // 和 Worker 一样在阻塞任务里访问运行时。仅检查输出无法区分通道复用与 exec 回退。
    tokio::task::spawn_blocking(|| {
        let f = Fixture::new()?;
        let e = &f.0;
        let sid = &f.1.id;
        e.start(&f.1)?;
        let probe = || -> Result<String> {
            let script = r#"printf '%s ' "$PPID"; tr '\0' ' ' </proc/$PPID/cmdline"#;
            let r = e.rpc(
                sid,
                &json!({"op":"command","argv":["/bin/bash","-c",script],"seconds":5}),
            )?;
            let bytes = B64.decode(r["stdout"].as_str().unwrap()).unwrap();
            Ok(String::from_utf8(bytes).unwrap())
        };
        let first = probe()?;
        assert_eq!(first, "1 /bin/opensandbox-guest kernel channel-v1 ");
        e.transition_light(sid, true)?;
        e.transition_light(sid, false)?;
        assert_eq!(probe()?, first);
        e.checkpoint(&f.1)?;
        e.restore(&f.1, &e.snapshot(sid), sid, 0)?;
        assert_eq!(probe()?, first);
        // 在副作用落盘后冻结真实客体，令宿主收不到回复。超时后只能关闭通道，
        // 不能再通过 exec 重投。解冻后下一条命令应正常走兼容路径。
        let proof = e.work(sid).join("once");
        let reply = std::thread::scope(|scope| {
            let freeze = scope.spawn(|| {
                for _ in 0..300 {
                    // shell 重定向会先创建空文件，等首个字节可见再冻结，才能验证超时后没有重复写入。
                    if proof.metadata().is_ok_and(|m| m.len() > 0) {
                        return e.transition_light(sid, true);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("首条命令未写入工作盘");
            });
            let result = e.rpc(sid, &json!({"op":"command","argv":["/bin/bash","-c","printf x >> once; sleep 8"],"seconds":1}));
            freeze.join().unwrap().unwrap();
            result
        });
        e.transition_light(sid, false)?;
        assert_eq!(reply.unwrap_err().code, 504);
        assert_ne!(probe()?, first);
        assert_eq!(std::fs::read(proof)?, b"x");
        Ok(())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn restore_after_worker_lost_stdio() -> Result<()> {
    tokio::task::spawn_blocking(|| {
        let mut f = Fixture::new()?;
        let sid = f.1.id.clone();
        f.0.start(&f.1)?;
        assert_eq!(f.cell("counter=41; counter")?, "41");
        // 模拟接管。新 Worker 只能通过 exec 访问旧实例，随后检查点中已没有管道读线程。
        f.0 = Engine::new()?;
        assert_eq!(f.cell("counter+=1; counter")?, "42");
        f.0.checkpoint(&f.1)?;
        f.0.restore(&f.1, &f.0.snapshot(&sid), &sid, 0)?;
        assert_eq!(f.cell("counter")?, "42");
        Ok(())
    })
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the packaged gVisor control binary"]
async fn runsc_control_interop() -> Result<()> {
    tokio::task::spawn_blocking(|| {
        let mut f = Fixture::new()?;
        let sid = &f.1.id;
        let e = &mut f.0;
        e.start_freezer()?;
        e.start(&f.1)?;
        let cli = Engine::new()?;
        // 双向核对 OCI 持久状态，重复暂停必须拒绝，避免在内核叠加两次冻结。
        e.try_freezer(sid, true).unwrap()?;
        assert!(cli.is_paused(sid)?);
        assert!(e.try_freezer(sid, true).unwrap().is_err());
        cli.transition_light(sid, false)?;
        cli.transition_light(sid, true)?;
        e.try_freezer(sid, false).unwrap()?;
        assert!(!cli.is_paused(sid)?);
        // 浅停后直接形成持久检查点。恢复后同一 ID 对应全新的运行时。
        e.transition_light(sid, true)?;
        e.checkpoint(&f.1)?;
        e.restore(&f.1, &e.snapshot(sid), sid, 0)?;
        e.try_freezer(sid, true).unwrap()?;
        assert!(cli.is_paused(sid)?);
        e.try_freezer(sid, false).unwrap()?;
        // 非规范 ID 令控制进程退出且不返回回执。下一次独立请求仍能用 CLI 切换。
        assert!(e.try_freezer("rl-invalid", true).unwrap().is_err());
        assert!(!cli.is_paused(sid)?);
        assert!(e.try_freezer(sid, true).is_none());
        e.transition_light(sid, true)?;
        assert!(cli.is_paused(sid)?);
        e.transition_light(sid, false)?;
        e.ready(sid)
    })
    .await
    .unwrap()
}

#[test]
fn live_capture_failure_resumes_parent() -> Result<()> {
    let f = Fixture::new()?;
    let e = &f.0;
    let sid = &f.1.id;
    e.start(&f.1)?;
    assert_eq!(f.cell("value=41; value")?, "41");
    // 预置同名目标让密封阶段失败，验证嵌套暂停已解除，临时明文未残留。
    let existing = tempfile::tempdir()?;
    assert!(e.capture_copy(&f.1, existing.path(), true).is_err());
    assert!(!e.is_paused(sid)?);
    assert_eq!(f.cell("value+1")?, "42");
    for entry in std::fs::read_dir(e.bundle(sid))? {
        assert!(
            !entry?
                .file_name()
                .to_string_lossy()
                .starts_with("capturing-")
        );
    }
    Ok(())
}

#[test]
fn live_resize_restore_and_clone() -> Result<()> {
    let mut f = Fixture::new()?;
    let e = &f.0;
    let sid = &f.1.id;
    e.start(&f.1)?;
    let cg = disk::group(sid);
    let procs = || std::fs::read_to_string(cg.join("cgroup.procs")).unwrap();
    let kernel = procs();
    assert!(!kernel.is_empty());
    assert_eq!(f.cell("import os; state=[40]; out=open('proof','w+'); out.write('A');out.flush();os.environ['TOOL_NAME']")?,"'opensandbox'");
    // 首个单元按需创建解释器。先确认原沙箱仍在，再用包含解释器的进程集核对两次调配。
    let pids = procs();
    assert!(kernel.lines().all(|pid| pids.lines().any(|p| p == pid)));
    let larger = Shape {
        cpu: 1.5,
        memory: 512,
        disk: 128,
    };
    let actual = e.resize(sid, larger)?;
    assert_eq!(actual.shape, larger);
    assert_eq!(pids, procs());
    assert_eq!(
        f.cell("out.write('B');out.flush(); state.append(2);sum(state)")?,
        "42"
    );
    assert_eq!(
        f.cell("used=bytearray(128*1024*1024);len(used)")?,
        "134217728"
    );
    let shrink = Shape {
        memory: 128,
        ..larger
    };
    assert_eq!(e.resize(sid, shrink).unwrap_err().code, 409);
    assert_eq!(f.cell("del used; big=open('big','wb'); big.write(b'x'*(17*1024*1024));big.close();len(open('proof').read())")?,"2");
    assert_eq!(
        e.resize(sid, Shape { disk: 16, ..larger })
            .unwrap_err()
            .code,
        409
    );
    assert_eq!(f.cell("os.unlink('big');sum(state)")?, "42");
    let actual = e.resize(sid, Shape::default())?;
    assert_eq!(actual.shape, Shape::default());
    assert_eq!(pids, procs());
    let bytes = e.checkpoint(&f.1)?;
    assert!(!disk::populated(sid) && !e.work(sid).exists());
    let mut clone = Fixture::new()?;
    clone.1.cfg.shape.disk = 96;
    e.restore(&clone.1, &e.snapshot(sid), sid, 0)?;
    assert_eq!(
        clone.cell("out.write('C');out.flush();(sum(state),open('proof').read())")?,
        "(42, 'ABC')"
    );
    f.1.cfg.shape.disk = 80;
    e.restore(&f.1, &e.snapshot(sid), sid, 0)?;
    assert_eq!(
        f.cell("out.write('D');out.flush();(sum(state),open('proof').read())")?,
        "(42, 'ABD')"
    );
    assert_eq!(disk::usage(sid, &e.work(sid))?.shape.disk, 80);
    assert_eq!(clone.cell("open('proof').read()")?, "'ABC'");
    println!(
        "1/256/64 → 1.5/512/128 → 1/256/64 · PID stable · unsafe shrink refused · snapshot {bytes} bytes · fork ABC, source ABD"
    );
    Ok(())
}

#[test]
fn isolated_browser_uses_private_cdp() -> Result<()> {
    let mut f = Fixture::new()?;
    let root = crate::distribution::mounted_public_root(&f.0.image).unwrap();
    if !root.join("opt/browser/chrome-headless-shell").is_file() {
        eprintln!("SKIP 基础镜像未包含 Chromium");
        return Ok(());
    }
    let template = crate::browser::template();
    f.1.cfg.shape.memory = 512;
    f.1.cfg.browser = true;
    f.1.cfg.template = "browser".into();
    f.1.cfg.start = template["startCommand"].as_str().unwrap().to_owned();
    f.1.cfg.ready = template["readyCommand"].as_str().unwrap().to_owned();
    let e = &f.0;
    let sid = &f.1.id;
    e.start(&f.1)?;
    let rpc = |action: &str, args: V| {
        e.rpc(
            sid,
            &merge(json!({"op":"browser","action":action,"seconds":12}), args),
        )
    };
    let shell = |code: &str| e.rpc(sid, &json!({"op":"command","argv":["/bin/bash","-c",code]}));
    let start = rpc("start", json!({"width":1024,"height":720}))?;
    assert_eq!(start["running"], true, "{start}");
    let pid = start["pid"].as_u64().unwrap();
    // PID1、浏览器服务、Chrome、业务命令实际身份均须没有可传播能力，且不能改回受保护身份。
    let check = || -> Result<()> {
        let audit = shell(&format!(
            r#"
            set -eu
            browser=$(awk '/^PPid:/ {{print $2}}' /proc/{pid}/status)
            for p in 1 "$browser" {pid} $$; do
                case "$p" in 1|$$) uid=1000;; *) uid=1001;; esac
                awk -v uid="$uid" '
                  /^Uid:/ {{ if($2!=uid || $3!=uid || $4!=uid || $5!=uid) exit 1; u++ }}
                  /^Cap(Inh|Eff|Prm|Amb):/ {{ if($2 !~ /^0+$/) exit 1; n++ }}
                  END {{ if(n!=4 || u!=1) exit 1 }}
                ' /proc/"$p"/status
            done
            node -e 'try {{process.setuid(1001); process.exit(2)}} catch(e) {{if(e.code!=="EPERM")throw e}}'
            test -d downloads
            test "$(stat -c '%u:%a' /tmp/chromium-*)" = 1001:700
            if ls /tmp/chromium-*/; then exit 3; fi
            if /bin/opensandbox-guest browser-init; then exit 4; fi
            echo '{{"op":"browser","action":"stop"}}' | /bin/opensandbox-guest | grep -q 403
        "#
        ))?;
        assert_eq!(audit["exitCode"], 0, "{audit}");
        Ok(())
    };
    check()?;
    assert_eq!(
        shell(
            "printf '<h1>Chromium</h1><a id=d download=proof.txt href=data:text/plain,hello>file</a>' >public/index.html"
        )?["exitCode"],
        0
    );
    let r = rpc("navigate", json!({"url":"http://127.0.0.1:8000/"}))?;
    assert_eq!(r["running"], true, "{r}");
    let shot = rpc("screen", json!({}))?;
    assert!(
        shot["data"]
            .as_str()
            .is_some_and(|v| v.starts_with("iVBORw0KGgo") && v.len() > 2000)
    );
    let download = rpc("click", json!({"selector":"#d"}))?;
    assert_eq!(download["running"], true, "{download}");
    let read = shell(
        "for i in $(seq 1 50);do if test -r downloads/proof.txt; then break;fi;sleep .05;done; ls -l downloads >&2; cat downloads/proof.txt",
    )?;
    assert_eq!(read["stdout"], "aGVsbG8=", "{read}");
    let before = rpc("screen", json!({}))?;
    let bytes = e.checkpoint(&f.1)?;
    assert!(!disk::populated(sid));
    e.restore(&f.1, &e.snapshot(sid), sid, 0)?;
    let resumed = rpc("screen", json!({}))?;
    assert_eq!(resumed["pid"], pid);
    assert!(before["data"].is_string() && before["data"] == resumed["data"]);
    check()?;
    let layout = rpc("captureLayout", json!({}))?;
    assert_eq!(layout["frame"]["width"], 640, "{layout}");
    assert_ne!(layout["frame"]["data"], resumed["data"]);
    // 随机像素构成的 PNG 会超过 Guest 单次回包上限。压缩后仍应能复用原 CDP 会话。
    let noise = shell(
        r#"
        cat > public/noise.html <<'HTML'
<style>body{margin:0;overflow:hidden}</style>
<canvas width="1024" height="720"></canvas><script>
const ctx=document.querySelector("canvas").getContext("2d")
const frame=ctx.createImageData(1024,720)
for(let i=0;i<frame.data.length;i++)frame.data[i]=i%4===3?255:Math.random()*256
ctx.putImageData(frame,0,0)
</script>
HTML
    "#,
    )?;
    assert_eq!(noise["exitCode"], 0);
    let r = rpc(
        "navigate",
        json!({"url":"http://127.0.0.1:8000/noise.html"}),
    )?;
    assert_eq!(r["running"], true);
    let large = rpc("screen", json!({}))?;
    assert_eq!(large["pid"], pid);
    assert_eq!(large["format"], "jpeg");
    assert_eq!(rpc("captureLayout", json!({}))?["frame"], V::Null);
    assert!(
        large["data"]
            .as_str()
            .is_some_and(|v| v.starts_with("/9j/"))
    );
    assert_eq!(
        rpc("viewport", json!({"width":1280,"height":800}))?["pid"],
        pid
    );
    assert_eq!(rpc("newPage", json!({}))?["width"], 1280);
    let blank = rpc("clearProfile", json!({"pid":pid}))?;
    assert_eq!(blank["width"], 1280, "{blank}");
    assert_ne!(blank["pid"], pid);
    assert_eq!(
        shell("set -- /tmp/chromium-*; test $# -eq 1")?["exitCode"],
        0
    );
    assert_eq!(rpc("stop", json!({}))?["running"], false);
    // 原生 Playwright 自建进程，也必须走 gVisor 中普通用户的命令入口。
    let demo=e.rpc(sid,&json!({"op":"command","seconds":15,"argv":["node","-e",include_str!("../browser-playwright.cjs")]}))?;
    assert_eq!(demo["exitCode"], 0, "{demo}");
    assert_eq!(demo["stdout"], "cGxheXdyaWdodC1vawo=");
    // 容器进程描述错配时不得让浏览器用户代执行命令。
    std::fs::copy(
        e.bundle(sid).join("browser.json"),
        e.bundle(sid).join("client.json"),
    )?;
    assert_eq!(shell("echo unsafe")?["error"], 403);
    // 模拟磁盘上两份描述文件都丢失，默认 exec 不得带着引导能力运行客户命令。
    std::fs::remove_file(e.bundle(sid).join("client.json"))?;
    std::fs::remove_file(e.bundle(sid).join("browser.json"))?;
    assert!(shell("echo unsafe").is_err());
    println!(
        "PASS 512 MiB Chromium CDP, sandbox download, snapshot {bytes} bytes, same browser PID"
    );
    Ok(())
}

#[test]
fn legacy_checkpoint_can_be_restored_and_resealed() -> Result<()> {
    use crate::checkpoint::Checkpoint;
    use std::fs;
    let source = Fixture::new()?;
    let engine = &source.0;
    let sid = &source.1.id;
    let run = |id: &str, code: &str| -> Result<V> {
        let reply = engine.rpc(
            id,
            &json!({"op":"code","language":"javascript","seconds":5,"code":code}),
        )?;
        Ok(reply["events"].as_array().and_then(|ev| ev.last()).unwrap()["text"].clone())
    };
    engine.start(&source.1)?;
    assert_eq!(run(sid, "let retained = 41; retained")?, "41");
    fs::write(engine.work(sid).join("keep"), b"legacy")?;
    engine.checkpoint(&source.1)?;

    // 使用真实 runsc 捕获物还原升级前的检查点目录，验证原地读取和另存时升级两条路径。
    let stage = tempfile::tempdir_in(&engine.root)?;
    let raw = stage.path().join("raw");
    let files = stage.path().join("files");
    fs::create_dir(&raw)?;
    fs::create_dir(&files)?;
    let checkpoint = Checkpoint::of(&source.1);
    checkpoint.load(&engine.snapshot(sid), true, Some(&files), Some(&raw))?;
    fs::rename(files, raw.join("files"))?;
    let manifest = disk::manifest(&raw, sid, 0, &source.1.cfg.image)?;
    disk::atomic(&raw.join("manifest"), &manifest)?;
    let child = Fixture::new()?;
    engine.restore(&child.1, &raw, sid, 0)?;
    assert_eq!(run(&child.1.id, "++retained")?, "42");
    assert_eq!(fs::read(engine.work(&child.1.id).join("keep"))?, b"legacy");

    let sealed = stage.path().join("sealed");
    checkpoint.duplicate(&raw, &sealed, true, true)?;
    assert!(!sealed.join("files").exists() && sealed.join("memory.enc").is_file());
    engine.restore(&source.1, &sealed, sid, 0)?;
    assert_eq!(run(sid, "retained")?, "41");
    assert_eq!(fs::read(engine.work(sid).join("keep"))?, b"legacy");
    Ok(())
}

#[path = "juicefs.rs"]
mod juicefs;
