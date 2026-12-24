#!/usr/bin/env bash
# 使用独立 Compose 测试栈的数据库与 S3，真实启动两个不同节点、独立数据盘和镜像缓存。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ ${COMPOSE_PROJECT_NAME:-} == osci* && $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]]
tmp=$(mktemp -d "$PWD/.cache/takeover.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
bash deploy/worker-pack.sh | tar -C "$tmp" -xz
export OPENSANDBOX_STATE=$(realpath "${OPENSANDBOX_STATE:-.state}")
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_PORT=43161 OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_URL=http://127.0.0.1:43161
export OPENSANDBOX_NODE=node-a OPENSANDBOX_WORKER_PORT=43162
bin=target/debug/opensandbox
mkdir -p "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
openssl rand -hex 32 > "$tmp/shared.key"
openssl rand -hex 32 > "$tmp/other.key"
a(){ OPENSANDBOX_RECOVERY_KEY_FILE="$tmp/shared.key" "$bin" "$@"; }
b(){ (cd "$tmp"; OPENSANDBOX_STATE="$tmp/.state" OPENSANDBOX_NODE=node-b OPENSANDBOX_WORKER_PORT=43163 OPENSANDBOX_RECOVERY_KEY_FILE="$tmp/$1.key" "$bin" "$2"); }
cleanup(){
  "$bin" api-down && a worker-down && b shared worker-down && "$bin" clean-test && rm -rf -- "$tmp"
}
trap cleanup EXIT
a worker-up
"$bin" api-up
node tests/worker-takeover.mjs create "$tmp"
a worker-down
b other worker-up
node tests/worker-takeover.mjs denied "$tmp"
b other worker-down
b shared worker-up
node tests/worker-takeover.mjs restore "$tmp"
b shared worker-down
a worker-up
node tests/worker-takeover.mjs return "$tmp"
b shared worker-up
node tests/recovery-points.mjs
