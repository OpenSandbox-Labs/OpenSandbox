#!/usr/bin/env bash
# 仅复用实验环境 PostgreSQL、Redis 的连接凭据。所有服务密钥和执行节点均在新私有目录生成。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
bin=$PWD/target/debug/opensandbox
[[ $EUID == 0 && -x $bin && -x .cache/runsc && -s .cache/image ]]
exec 8>.cache/checkpoint-keys.lock
flock -n 8
if [[ -n $(ss -H -lnt '( sport = :22180 or sport = :22181 )') ]]; then
  echo '检查点换密验收端口占用，未启动服务。' >&2
  exit 1
fi
deps=${OPENSANDBOX_STATE:-$PWD/.state}
base=$(mktemp -d /tmp/opensandbox-ck.XXXXXXXX)
unset OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_POOL_ID
# 状态目录稍后会删除，已签名镜像的只读挂载沿用测试发布机目录。
export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:-$PWD/.state}/distribution}"
export OPENSANDBOX_STATE=$base/state OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_NODE=node-local OPENSANDBOX_PORT=22180 OPENSANDBOX_WORKER_PORT=22181 OPENSANDBOX_TLS_PORT=0
export OPENSANDBOX_URL=http://127.0.0.1:22180
cleanup(){
  local result=$?
  trap - EXIT
  [[ $base =~ ^/tmp/opensandbox-ck\.[0-9A-Za-z]{8}$ && $(stat -c '%a %u' "$base") == '700 0' ]]
  if [[ -d "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE" ]]; then
    "$bin" api-down
    "$bin" worker-down
    "$bin" clean-test
  fi
  bash deploy/volumes.sh unmount
  ! grep -Fq " $base/" /proc/self/mountinfo || { echo '测试挂载未完全清理，保留现场' >&2; exit 1; }
  rm -rf --one-file-system -- "$base"
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
mkdir -m 0700 "$OPENSANDBOX_STATE"
bash deploy/volumes.sh xfs
for key in pg-user redis-token; do install -m 0600 "$deps/$key" "$OPENSANDBOX_STATE/$key"; done
for key in session.key worker.key admin.key demo.key other.key; do openssl rand -hex 32 > "$OPENSANDBOX_STATE/$key"; done
"$bin" worker-up 8>&-
"$bin" api-up 8>&-
node tests/checkpoint-keys.mjs 8>&-
