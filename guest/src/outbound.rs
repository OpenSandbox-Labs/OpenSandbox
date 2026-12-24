//! Worker 主动经端口桥接入，应用只访问回环代理。Guest 不持有签发私钥。
use std::{
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};

pub fn start() -> io::Result<()> {
    let apps = Arc::new(TcpListener::bind("127.0.0.1:18761")?);
    apps.set_nonblocking(true)?;
    let workers = Arc::new(TcpListener::bind("127.0.0.1:18762")?);
    // 连接不能无限消耗 PID 配额。每个槽只处理一对连接及一个反向复制线程。
    for slot in 0..8 {
        let (apps, workers) = (apps.clone(), workers.clone());
        thread::Builder::new().spawn(move || loop {
            match workers.accept() {
                Ok((worker, _)) => {
                    let _ = serve(worker, &apps, slot);
                }
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        })?;
    }
    Ok(())
}

fn serve(mut worker: TcpStream, apps: &TcpListener, slot: usize) -> io::Result<()> {
    worker.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut size = [0; 4];
    worker.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if !(1..=65536).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pem = vec![0; len];
    worker.read_exact(&mut pem)?;
    // 混合模式下直连和代理共用同一套 TLS 环境变量，保留客体自带的公共信任根。
    if let Ok(roots) = fs::read("/etc/ssl/certs/ca-certificates.crt") {
        pem.push(b'\n');
        pem.extend_from_slice(&roots);
    }
    // 独立临时文件只允许新建，避免跟随用户预置的符号链接写入其他文件。
    let tmp = format!("/tmp/.opensandbox-outbound-{slot}.tmp");
    let _ = fs::remove_file(&tmp);
    fs::File::create_new(&tmp)?.write_all(&pem)?;
    fs::rename(tmp, "/tmp/opensandbox-outbound.crt")?;
    worker.write_all(&[1])?;

    // 恢复后旧桥可能已断开。等待时先探测 EOF，避免旧槽拿走下一条请求。
    worker.set_nonblocking(true)?;
    let mut app = loop {
        match worker.peek(&mut [0]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            _ => return Ok(()),
        }
        match apps.accept() {
            Ok((app, _)) => break app,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e),
        }
    };
    app.set_nonblocking(false)?;
    worker.set_nonblocking(false)?;
    worker.set_read_timeout(None)?;
    worker.write_all(&[2])?;
    let (mut input, mut upstream) = (app.try_clone()?, worker.try_clone()?);
    let upload = thread::Builder::new().spawn(move || {
        let _ = io::copy(&mut input, &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    })?;
    let result = io::copy(&mut worker, &mut app);
    let _ = app.shutdown(Shutdown::Both);
    let _ = worker.shutdown(Shutdown::Both);
    let _ = upload.join();
    result.map(|_| ())
}
