#!/usr/bin/env bash
# 从安装目录核对本机执行所需的二进制、只读根和资源控制器，实际创建由 smoke 验证。
set -euo pipefail
[[ -x .cache/runsc && -s .cache/image ]] || { echo '请先执行 ./opensandbox build'; exit 1; }
bash deploy/distribution.sh check
bash deploy/volumes.sh check
image=$(<.cache/image)
[[ $image =~ ^[0-9a-f]{64}$ ]] || { echo '基础镜像摘要无效' >&2; exit 1; }
cache=${OPENSANDBOX_STATE:-$PWD/.state}/distribution
if [[ -f .release-image ]]; then cache=/var/lib/opensandbox/distribution; fi
view=${OPENSANDBOX_DISTRIBUTION_DIR:-$cache}/scoped/public/roots/$image
# API 可能由其他节点提供容量，必须另外核对本机实际挂载的签名视图。
findmnt -n --mountpoint "$view" -t overlay -O ro >/dev/null && [[ -x $view/bin/opensandbox-guest ]] ||
  { echo '本机缺少已挂载的只读基础镜像，请检查 Worker 日志' >&2; exit 1; }
.cache/runsc --version
for key in cpu memory pids; do
  grep -qw "$key" /sys/fs/cgroup/cgroup.controllers || { echo "缺少 cgroup v2 控制器 $key";exit 1; }
done
curl -q --noproxy '*' -fsS --max-time 10 "http://127.0.0.1:${OPENSANDBOX_PORT:-18789}/readyz" |
  jq -e '.status=="ready" and .postgres=="up" and .redis=="up" and (.workers|numbers)>0' >/dev/null
echo '通过  本机 gVisor、只读基础镜像、XFS 项目配额、cgroup v2、API、PostgreSQL、Redis 和 Worker'
