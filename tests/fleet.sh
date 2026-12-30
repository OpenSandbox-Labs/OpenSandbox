#!/usr/bin/env bash
# 两个独立 runsc 根、两个 API，共用全新的测试 schema 和 Redis 前缀。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}" OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)"
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
bash deploy/volumes.sh xfs
exec 8>"$OPENSANDBOX_STATE/accept.lock"
flock 8
unset OPENSANDBOX_POOL_ID
export OPENSANDBOX_NODE=fleet-a OPENSANDBOX_TLS_PORT=0
# 由内核挑选四个未占用的回环端口。启动入口仍逐个验证独占绑定，不复用已有服务。
read -r OPENSANDBOX_PORT OPENSANDBOX_SECOND_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_FLEET_PORT < <(node --input-type=module <<'JS'
import { createServer } from 'node:net'
import { once } from 'node:events'
const sockets=[]
while(sockets.length<4){
  const s=createServer().listen(0,'127.0.0.1')
  await once(s,'listening')
  if(s.address().port>=60000) s.close()
  else sockets.push(s)
}
console.log(sockets.map(s=>s.address().port).join(' '))
for(const s of sockets)s.close()
JS
)
export OPENSANDBOX_PORT OPENSANDBOX_SECOND_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_FLEET_PORT OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
bin=$PWD/target/debug/opensandbox
cleanup(){
  local ret=$?
  trap - EXIT
  OPENSANDBOX_PORT="$OPENSANDBOX_SECOND_PORT" "$bin" api-down || ret=1
  "$bin" api-down || ret=1
  OPENSANDBOX_NODE=fleet-b OPENSANDBOX_WORKER_PORT="$OPENSANDBOX_FLEET_PORT" "$bin" worker-down || ret=1
  "$bin" worker-down || ret=1
  "$bin" clean-test
  [[ ! -e "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE" ]]
  if [[ $suite == failover ]]; then rm -f -- "$OPENSANDBOX_STATE/$OPENSANDBOX_NAMESPACE.recovery"; fi
  exit "$ret"
}
trap cleanup EXIT
suite=fleet
if [[ ${1:-} == scheduling ]]; then suite=scheduling; fi
if [[ ${1:-} == failover ]]; then
  : "${OPENSANDBOX_ARTIFACT_ENDPOINT:?跨节点验收需要共享制品存储}"
  suite=failover
  export OPENSANDBOX_RECOVERY_KEY_FILE="$OPENSANDBOX_STATE/$OPENSANDBOX_NAMESPACE.recovery"
  openssl rand -hex 32 > "$OPENSANDBOX_RECOVERY_KEY_FILE"
fi

"$bin" worker-up 8>&-
"$bin" api-up 8>&-
# 调度用例在第二个节点入池前启动副本，验证尚未刷新的索引不会漏掉新成员。
if [[ $suite != scheduling ]]; then
  OPENSANDBOX_PORT="$OPENSANDBOX_SECOND_PORT" "$bin" api-up 8>&-
fi
node "tests/$suite.mjs" 8>&-
