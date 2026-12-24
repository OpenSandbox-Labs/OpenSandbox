#!/usr/bin/env bash
# 从安装目录核对本机执行所需的二进制、只读根和资源控制器，实际创建由 smoke 验证。
set -euo pipefail
[[ -x .cache/runsc && -s .cache/image && -d .cache/images/$(cat .cache/image) ]] || { echo '请先执行 ./opensandbox build'; exit 1; }
.cache/runsc --version
for key in cpu memory pids; do
  grep -qw "$key" /sys/fs/cgroup/cgroup.controllers || { echo "缺少 cgroup v2 控制器 $key";exit 1; }
done
curl -q --noproxy '*' -fsS --max-time 10 "http://127.0.0.1:${OPENSANDBOX_PORT:-18789}/readyz" |
  jq -e '.status=="ready" and .postgres=="up" and .redis=="up" and (.workers|numbers)>0' >/dev/null
echo '通过  本机 gVisor、cgroup v2、API、PostgreSQL、Redis 和 Worker'
