#!/usr/bin/env bash
# 同机双 Worker，各有独立 XFS、FUSE 和本地缓存，共用真实 Compose 元数据和制品服务。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export OPENSANDBOX_STATE=$(realpath "${OPENSANDBOX_STATE:-.state/compose-worker}")
export OPENSANDBOX_JUICEFS_ROOT=${OPENSANDBOX_JUICEFS_ROOT:-$OPENSANDBOX_STATE/juicefs}
: "${OPENSANDBOX_ARTIFACT_ENDPOINT:?请指定隔离测试制品服务}"
[[ $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]]
bash deploy/volumes.sh check
tmp=$(mktemp -d "$PWD/.cache/volume-workers.XXXXXXXX")
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_NODE=node-a OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_TEST_VOLUME_PAIR=1
export OPENSANDBOX_RECOVERY_KEY_FILE=$tmp/recovery.key
openssl rand -hex 32 > "$tmp/recovery.key"
export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-$OPENSANDBOX_STATE/distribution}
export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-$OPENSANDBOX_STATE/distribution.pub}
read -r OPENSANDBOX_PORT OPENSANDBOX_SECOND_PORT OPENSANDBOX_WORKER_PORT second < <(node --input-type=module <<'JS'
import {createServer} from 'node:net'
import {once} from 'node:events'
const servers=[]
while(servers.length<4){
  const s=createServer().listen(0,'127.0.0.1')
  await once(s,'listening')
  if(s.address().port>=60000)s.close()
  else servers.push(s)
}
console.log(servers.map(s=>s.address().port).join(' '))
servers.forEach(s=>s.close())
JS
)
export OPENSANDBOX_PORT OPENSANDBOX_SECOND_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
for name in pg-user redis-token session.key worker.key artifact-access artifact-secret juicefs-pg; do
  install -m600 "$OPENSANDBOX_STATE/$name" "$tmp/$name"
done
bin=target/debug/opensandbox
peer() (
  export OPENSANDBOX_NODE=node-b OPENSANDBOX_WORKER_PORT="$second"
  export OPENSANDBOX_STATE=$tmp OPENSANDBOX_XFS_ROOT=$tmp/xfs OPENSANDBOX_XFS_SIZE_GIB=2 OPENSANDBOX_JUICEFS_ROOT=$tmp/juicefs
  case "$1" in
    mount|unmount) bash deploy/volumes.sh "$1" ;;
    *) "$bin" "$@" ;;
  esac
)
replica() { OPENSANDBOX_PORT=$OPENSANDBOX_SECOND_PORT "$bin" "$@"; }
cleanup() {
  local ret=$?
  trap - EXIT
  replica api-down || ret=1
  "$bin" api-down || ret=1
  peer worker-down || ret=1
  "$bin" worker-down || ret=1
  "$bin" clean-test || ret=1
  if peer unmount && ! findmnt -rn -o TARGET | grep -F "$tmp/" >/dev/null; then
    rm -rf --one-file-system -- "$tmp"
  else ret=1; fi
  exit "$ret"
}
trap cleanup EXIT
peer mount
"$bin" worker-up
peer worker-up
"$bin" api-up
replica api-up
node tests/volume-scheduling.mjs
