#!/usr/bin/env bash
# 在已安装的 ACK 环境验证公开入口，保持执行池原状。
set -euo pipefail
cd "$(dirname "$0")/.."
report=$(./opensandbox doctor) || { echo "$report"; exit 1; }
echo "$report"
volume='制品卷 Bound · RWX'
if [[ -f ${OPENSANDBOX_STATE:-.state}/single-node ]]; then volume='制品卷 Bound · 单节点 RWO'; fi
for item in 'Kubernetes API Server 可达' 'RBAC 预期 yes 的 19 项权限' 'RBAC 预期 no 的 6 项权限' \
  "$volume" '控制服务 · PostgreSQL · Redis · Worker 心跳'; do
  grep -Fxq "通过  $item" <<<"$report"
done
grep -Eq '^(通过  执行池 Ready 且未封锁 [1-9][0-9]*/[1-9][0-9]*|待核  执行池匹配 0 台，可能已缩零，需核对标签和扩容策略)$' <<<"$report"
