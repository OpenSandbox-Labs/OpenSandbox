#!/usr/bin/env bash
# 只把常驻 Guest 链接成静态 PIE，避免每次启动和 exec 都通过 Gofer 装载动态库。
# 解释器按需启动并保留动态链接，使用模板内的 CPython 运行库。
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --manifest-path guest/Cargo.toml --bin opensandbox-interpreter "$@"
cargo rustc --locked --manifest-path guest/Cargo.toml --bin opensandbox-guest "$@" -- -C target-feature=+crt-static
