#!/usr/bin/env bash
# 控制程序使用上游生成的 Go 绑定。升级 runsc 时需要重新核对状态结构并执行双向互操作验收。
set -euo pipefail
cd "$(dirname "$0")/.."
grep -qx 'version=20260810.0' deploy/rootfs.sh
out="$PWD/.cache/runsc-control"
mkdir -p .cache
cd deploy/gvisor-control
CGO_ENABLED=0 go build -mod=readonly -buildvcs=false -trimpath -ldflags='-s -w' -o "$out" .
