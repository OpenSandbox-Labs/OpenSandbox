#!/usr/bin/env bash
# 独立命名空间和节点目录，共用测试数据库与制品桶。只给源节点开启定时检查点。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ ${COMPOSE_PROJECT_NAME:-} == osci* && $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]]
export OPENSANDBOX_DISTRIBUTION_MODE=local
unset OPENSANDBOX_JUICEFS_ROOT
tmp=$(mktemp -d "$PWD/.cache/auto-takeover.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
bash deploy/worker-pack.sh | tar -C "$tmp" -xz
export OPENSANDBOX_STATE=$(realpath "${OPENSANDBOX_STATE:-.state}")
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_NODE=node-a OPENSANDBOX_TLS_PORT=0
unset OPENSANDBOX_POOL_ID OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS
read -r OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT second < <(node --input-type=module <<'JS'
import { createServer } from 'node:net'
import { once } from 'node:events'
const sockets=[]
while(sockets.length<3){
  const s=createServer().listen(0,'127.0.0.1')
  await once(s,'listening')
  if(s.address().port>=60000) s.close()
  else sockets.push(s)
}
console.log(sockets.map(s=>s.address().port).join(' '))
for(const s of sockets)s.close()
JS
)
export OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
bin=target/debug/opensandbox
cleanup_script=$PWD/tests/worker-clean.sh
mkdir -p "$OPENSANDBOX_STATE/runs"
mkdir "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
openssl rand -hex 32 > "$tmp/shared.key"
export OPENSANDBOX_RECOVERY_KEY_FILE="$tmp/shared.key"
a(){ OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS=30 "$bin" "$@"; }
b() (
  cd "$tmp"
  # 接管端只凭纳管包中的公钥从对象存储恢复，不能继承发布端的本地缓存或签名权。
  unset OPENSANDBOX_DISTRIBUTION_SIGNING_KEY OPENSANDBOX_CONFIG_DIR
  export OPENSANDBOX_NODE=node-b OPENSANDBOX_WORKER_PORT="$second" OPENSANDBOX_STATE="$tmp/.state"
  export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
  export OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_DISTRIBUTION_DIR="$tmp/.state/distribution"
  export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY="$tmp/.state/distribution.pub"
  case $1 in
    xfs) bash deploy/volumes.sh xfs ;;
    clean) bash deploy/volumes.sh unmount && bash "$cleanup_script" ;;
    *) "$bin" "$@" ;;
  esac
)
cleanup(){
  local ret=$?
  trap - EXIT
  # 异常退出也按 PID 启动时间、命名空间和可执行文件验证后解除测试进程暂停。
  if [[ -f $tmp/stopped ]]; then node tests/auto-takeover.mjs resume "$tmp" || ret=1; fi
  "$bin" api-down || ret=1
  a worker-down || ret=1
  b worker-down || ret=1
  if [[ -f $tmp/session.json ]]; then node tests/auto-takeover.mjs cleanup "$tmp" || ret=1; fi
  if "$bin" clean-test && b clean; then rm -rf --one-file-system -- "$tmp"; else ret=1; fi
  exit "$ret"
}
trap cleanup EXIT
bash deploy/volumes.sh xfs
b xfs
a worker-up
"$bin" api-up
node tests/auto-takeover.mjs create "$tmp"
b worker-up
node tests/auto-takeover.mjs failover "$tmp"
a worker-up
node tests/auto-takeover.mjs verify "$tmp"
