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
for port in PORT PG_PORT REDIS_PORT WORKER_PORT ARTIFACT_ENDPOINT ARTIFACT_BUCKET; do
  value=$(api printenv "OPENSANDBOX_$port")
  export "OPENSANDBOX_$port=$value"
done
# 正式发布包已包含运行时和根文件系统，源码入口仍按原流程构建。
if [[ ${OPENSANDBOX_PREBUILT:-0} != 1 ]]; then ./opensandbox build; fi
exec target/debug/opensandbox worker
