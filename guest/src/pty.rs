use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};

/// 一对已打开的 PTY fd。slave 只交给子进程成为 0/1/2，master 留在 guest 内
/// 读写；master 设置 CLOEXEC，避免被租户命令继承后逃逸生命周期管理。
pub struct Pty {
    pub master: File,
    pub slave: File,
}

fn cloexec(fd: i32) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// openpty 同时分配 master/slave，并预置窗口大小。Linux 上 pid 在 setsid 后
/// 同时成为会话首进程和前台进程组，kill(-pid) 仍能覆盖整个交互会话。
pub fn open(rows: u16, cols: u16) -> io::Result<Pty> {
    let mut master = -1;
    let mut slave = -1;
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &size,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // fd 立即交给 File 接管，后续 CLOEXEC 失败也会由 Drop 关闭，不会泄漏。
    let master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    cloexec(master.as_raw_fd())?;
    cloexec(slave.as_raw_fd())?;
    Ok(Pty { master, slave })
}

/// 对 master 调 TIOCSWINSZ 时，内核会向前台进程组发送 SIGWINCH，
/// 交互程序可据此重绘；不需要 guest 自己额外投递信号。
pub fn resize(master: &File, rows: u16, cols: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
