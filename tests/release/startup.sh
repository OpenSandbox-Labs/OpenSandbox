#!/usr/bin/env bash
set -euo pipefail
repo=$PWD
cd /opt/opensandbox/current
set -a
source /etc/opensandbox/opensandbox.env
set +a
[[ ${COMPOSE_PROJECT_NAME:-} =~ ^osci[a-z0-9_-]*$ ]]
api() { docker compose exec -T api "$@" </dev/null; }
# 密钥只进压测进程环境，原始样本通过管道交给普通用户生成公开报告。
E2B_API_KEY=$(api cat /state/demo.key)
port=$(api printenv OPENSANDBOX_PORT)
export E2B_API_KEY OPENSANDBOX_URL="http://127.0.0.1:$port"
SAMPLES="$1" TEMPLATE=base CONCURRENCY=1 node "$repo/tests/startup-benchmark.mjs"
