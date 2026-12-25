#!/usr/bin/env bash
# 仅对专用空闲的测试节点执行，接入后保留节点和停调资源池供后续验收。
set -euo pipefail
set +x
umask 077
[[ $# -ge 2 && $# -le 3 ]] || { echo 'compose-ssh.sh IP USER [PORT]' >&2; exit 2; }
cd "$(dirname "$0")/.."
api() { docker compose exec -T api "$@" </dev/null; }
port=$(api printenv OPENSANDBOX_PORT)
state=$(mktemp -d)
trap 'rm -rf -- "$state"' EXIT
mkdir -p "$state/runs/opensandbox"
for file in admin.key demo.key "runs/opensandbox/api-$port.instance"; do
  api cat "/state/$file" > "$state/$file"
done
# 在安装前核实 CLI 与测试项目共用同一组凭据。
cmp -s <(api cat /state/worker.key) "${OPENSANDBOX_STATE:-$PWD/.state/compose-worker}/worker.key"
for key in PG_PORT REDIS_PORT ARTIFACT_ENDPOINT ARTIFACT_BUCKET; do
  value=$(api printenv "OPENSANDBOX_$key")
  export "OPENSANDBOX_$key=$value"
done
bash deploy/compose/ssh.sh "$@" | tee "$state/job"
pool=$(tail -1 "$state/job" | jq -er 'select(.status=="ready")|.pool')
OPENSANDBOX_STATE="$state" OPENSANDBOX_SSH_TEST_POOL="$pool" OPENSANDBOX_URL="http://127.0.0.1:$port" node --input-type=module <<'JS'
import { client, assert } from "./tests/runtime.mjs"
const admin=await client("admin")
try {
  const id=process.env.OPENSANDBOX_SSH_TEST_POOL
  const job=(await admin.ui("workers/ssh")).find(j=>j.pool===id)
  assert.equal(job.status,"ready")
  const pool=(await admin.ui("pools")).find(p=>p.id===id)
  assert.equal(pool.nodes.length,1)
  assert.equal(pool.nodes[0].id,job.node)
  assert.equal(pool.allocated.active,0)
  await admin.ui("pools/"+id,{mode:"paused",reason:"隔离专用 SSH 验收池"},"PATCH")
} finally { await admin.logout() }
JS
OPENSANDBOX_STATE="$state" OPENSANDBOX_SSH_TEST_POOL="$pool" OPENSANDBOX_URL="http://127.0.0.1:$port" node tests/ssh-smoke.mjs
