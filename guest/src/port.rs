//! 只在本次 runsc exec 的两条匿名管道与客体回环之间转发，不在沙箱或宿主新增监听。
use std::{
    fs::File,
    io::{self, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream},
    os::fd::AsFd,
    time::Duration,
};

pub fn bridge() -> io::Result<()> {
    // 端口桥只服务普通工作负载。不能由浏览器专用用户或有 Linux 能力的进程启动。
    let mut header = [0x2008_0522u32, 0]; // Linux capget v3，目标为本进程。
    let mut caps = [0u32; 6]; // 两组 effective、permitted、inheritable。
    if unsafe {
        libc::getuid() != 1000
            || libc::geteuid() != 1000
            || libc::getgid() != 1000
            || libc::getegid() != 1000
            || libc::syscall(libc::SYS_capget, header.as_mut_ptr(), caps.as_mut_ptr()) != 0
    } || caps != [0; 6]
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let port = std::env::args()
        .nth(2)
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut app = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    app.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut writer = app.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut writer);
        // 断开时唤醒另一个方向，即使应用正在等待下一条事件。
        let _ = writer.shutdown(Shutdown::Both);
    });
    // 绕过 stdout 的行缓冲，首字节只供 Worker 确认已连接，随后完全透传二进制。
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    output.write_all(&[1])?;
    io::copy(&mut app, &mut output)?;
    Ok(())
}
