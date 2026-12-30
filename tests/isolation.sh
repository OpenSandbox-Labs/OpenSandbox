#!/usr/bin/env bash
# 私有进程目录和测试命名空间。故障只操作本次创建的符号链接，原始 runsc 始终可用。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
home=$PWD
bin=$home/target/debug/opensandbox
[[ $EUID == 0 && -x $bin && -x .cache/runsc && -s .cache/image ]]
exec 8>.cache/isolation.lock
flock -n 8
if [[ -n $(ss -H -lnt '( sport = :21787 or sport = :21788 or sport = :21790 )') ]]; then
  echo '隔离演练端口占用，未启动服务。' >&2; exit 1
fi
deps=${OPENSANDBOX_STATE:-$home/.state}
base=$(mktemp -d /tmp/opensandbox-iso.XXXXXXXX)
export OPENSANDBOX_ISOLATION_DIR=$base OPENSANDBOX_STATE=$base/state OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_PORT=21787 OPENSANDBOX_SECOND_PORT=21788 OPENSANDBOX_WORKER_PORT=21790 OPENSANDBOX_TLS_PORT=0
export OPENSANDBOX_NODE=node-local OPENSANDBOX_URL=http://127.0.0.1:21787
mkdir -m 700 "$OPENSANDBOX_STATE" "$base/.cache"
for key in pg-user redis-token; do install -m 0600 "$deps/$key" "$OPENSANDBOX_STATE/$key"; done
for key in session.key worker.key admin.key demo.key other.key; do openssl rand -hex 32 > "$OPENSANDBOX_STATE/$key"; done
ln -s "$home/.cache/runsc" "$base/.cache/runsc"
cp .cache/image "$base/.cache/image"
image=$(<.cache/image)
[[ $image =~ ^[a-f0-9]{64}$ ]]
# 仅复用已验签的公共只读视图，工作盘和故障注入使用独立目录。
export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-$deps/distribution}"
OPENSANDBOX_DISTRIBUTION_MODE=local "$bin" distribution mount public "$image" >/dev/null
worker() { (cd "$base" && "$bin" "$@" 8>&-); }
second() { OPENSANDBOX_PORT=$OPENSANDBOX_SECOND_PORT "$bin" "$@" 8>&-; }
cleanup() {
  local result=$?
  trap - EXIT
  [[ $base =~ ^/tmp/opensandbox-iso\.[0-9A-Za-z]{8}$ && $(stat -c '%a %u' "$base") == '700 0' ]]
  ln -sfn "$home/.cache/runsc" "$base/.cache/runsc"
  second api-down
  "$bin" api-down
  worker worker-down
  worker clean-test
  bash deploy/volumes.sh unmount
  rm -rf --one-file-system -- "$base"
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
bash deploy/volumes.sh xfs
worker worker-up
"$bin" api-up 8>&-
second api-up
node tests/resize.mjs
if [[ ${1:-} == web ]]; then node tests/resize-web.mjs; fi
