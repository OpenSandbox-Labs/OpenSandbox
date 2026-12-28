//! 解释器进程单独链接 CPython 和 JS 引擎，PID 1 和命令通道无需加载这些库。
mod bash;
mod interpreter;
mod javascript;
mod python;
use opensandbox_guest::util;

fn main() {
    if interpreter::serve(&std::env::args().nth(1).unwrap_or_default()).is_err() {
        std::process::exit(1);
    }
}
