#!/usr/bin/env bash
# 宿主机负责 cgroup 和工作盘。执行端不需要管理员或演示账号密钥。
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state/compose-worker}"
mkdir -p "$OPENSANDBOX_STATE"
api() { docker compose exec -T api "$@" </dev/null; }
for name in pg-user redis-token session.key worker.key artifact-access artifact-secret; do
  api cat "/state/$name" > "$OPENSANDBOX_STATE/$name.tmp"
  test -s "$OPENSANDBOX_STATE/$name.tmp"
  mv "$OPENSANDBOX_STATE/$name.tmp" "$OPENSANDBOX_STATE/$name"
done
# 控制面和 exporter 不挂载卷密码。仅由受信的宿主安装进程提取元数据登录凭据。
docker compose exec -T pg cat /run/secrets/juicefs-pg </dev/null > "$OPENSANDBOX_STATE/juicefs-pg.tmp"
grep -Eq '^[0-9a-f]{64}$' "$OPENSANDBOX_STATE/juicefs-pg.tmp"
mv "$OPENSANDBOX_STATE/juicefs-pg.tmp" "$OPENSANDBOX_STATE/juicefs-pg"
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
export OPENSANDBOX_JUICEFS_ROOT=${OPENSANDBOX_JUICEFS_ROOT:-$OPENSANDBOX_STATE/juicefs}
for port in PORT PG_PORT REDIS_PORT WORKER_PORT ARTIFACT_ENDPOINT ARTIFACT_BUCKET; do
  value=$(api printenv "OPENSANDBOX_$port")
  export "OPENSANDBOX_$port=$value"
done
# 发行版随版本切换工作目录，签名包使用持久路径。源码版由 Worker 按状态目录隔离缓存。
if [[ ${OPENSANDBOX_PREBUILT:-0} == 1 ]]; then
  export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-/var/lib/opensandbox/distribution}
else
  ./opensandbox build
fi
bash deploy/distribution.sh init
bash deploy/volumes.sh mount
exec target/debug/opensandbox worker
