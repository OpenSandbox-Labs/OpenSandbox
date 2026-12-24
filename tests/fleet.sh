#!/usr/bin/env bash
# 两个独立 runsc 根、两个 API，共用全新的测试 schema 和 Redis 前缀。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export RELAY_STATE="${RELAY_STATE:-$PWD/.state}" RELAY_NAMESPACE="relay_test_$(openssl rand -hex 6)"
exec 8>"$RELAY_STATE/accept.lock"
flock 8
unset RELAY_POOL_ID
export RELAY_NODE=fleet-a RELAY_TLS_PORT=0
# 由内核挑选四个未占用的回环端口。启动入口仍逐个验证独占绑定，不复用已有服务。
read -r RELAY_PORT RELAY_SECOND_PORT RELAY_WORKER_PORT RELAY_FLEET_PORT < <(node --input-type=module <<'JS'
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
export RELAY_PORT RELAY_SECOND_PORT RELAY_WORKER_PORT RELAY_FLEET_PORT RELAY_URL="http://127.0.0.1:$RELAY_PORT"
bin=$PWD/target/debug/relay
cleanup(){
  local ret=$?
  trap - EXIT
  RELAY_PORT="$RELAY_SECOND_PORT" "$bin" api-down || ret=1
  "$bin" api-down || ret=1
  RELAY_NODE=fleet-b RELAY_WORKER_PORT="$RELAY_FLEET_PORT" "$bin" worker-down || ret=1
  "$bin" worker-down || ret=1
  "$bin" clean-test
  [[ ! -e "$RELAY_STATE/runs/$RELAY_NAMESPACE" ]]
  exit "$ret"
}
trap cleanup EXIT
"$bin" worker-up 8>&-
"$bin" api-up 8>&-
RELAY_PORT="$RELAY_SECOND_PORT" "$bin" api-up 8>&-
node tests/fleet.mjs 8>&-
