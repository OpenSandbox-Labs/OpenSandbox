#!/usr/bin/env bash
# 宿主的 Docker 网桥与客户机刚创建的 docker0 可能同网段。只从 QEMU 所在网络命名空间的回环发起转发。
set -euo pipefail
cd "$(dirname "$0")/.."
id=$(cat .cache/clean-vm/id)
[[ "$id" =~ ^[a-f0-9]{12}$ ]]
exec docker exec -i "opensandbox-ubuntu-$id" bash -ec '
  exec 4<>/dev/tcp/127.0.0.1/9922
  cat <&4 &
  opensandbox_reader=$!
  trap "kill $opensandbox_reader 2>/dev/null || true" EXIT
  cat >&4
'
