#!/usr/bin/env bash
# 仅在独立 schema、Redis 前缀、执行节点根目录和监听端口上验收。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
# 每套用例独享 schema，避免上个套件的余额、配额或登录策略影响下个套件。
core=(fast sdk append-read governance performance ports keys placement worker-routes ssh-policy mcp cells service filetools builds budget billing cli warm-scale snapshot shallow subtasks hotmount scenarios soak oci-web)
if [[ -x ".cache/images/$(cat .cache/image)/opt/browser/chrome-headless-shell" ]]; then core+=(chromium); fi
if [[ -f ".cache/desktop/$(cat .cache/image)" ]]; then core+=(desktop); fi
case "${1:-all}" in
  list) printf '%s\n' "${core[@]}"; exit ;;
  all) for suite in "${core[@]}"; do bash tests/accept.sh "$suite"; done; exit ;;
esac
export RELAY_NAMESPACE="relay_test_$(openssl rand -hex 6)"
export RELAY_PORT=19787 RELAY_WORKER_PORT=19790 RELAY_TLS_PORT=19443 RELAY_SECOND_PORT=19789 RELAY_TEST_SMTP=19793
# 分支回归使用不同端口段。共享同一执行节点时仍按状态目录互斥。
if [[ -n "${RELAY_TEST_BASE:-}" ]];then
  [[ "$RELAY_TEST_BASE" =~ ^[1-5][0-9]{4}$ ]] || exit 2
  export RELAY_PORT=$RELAY_TEST_BASE RELAY_WORKER_PORT=$((RELAY_TEST_BASE+1)) RELAY_TLS_PORT=$((RELAY_TEST_BASE+2))
  export RELAY_SECOND_PORT=$((RELAY_TEST_BASE+3)) RELAY_TEST_SMTP=$((RELAY_TEST_BASE+4))
fi
export RELAY_STATE="${RELAY_STATE:-$PWD/.state}"
if [[ "${1:-all}" = ops ]]; then
  export RELAY_ONCALL_PORT=19796 RELAY_OTLP_PORT=19796 RELAY_ESCALATE_SECONDS=6 RELAY_EXPORTER_PORT=19797
fi
exec 8>"$RELAY_STATE/accept.lock"
flock 8
bin=$PWD/target/debug/relay
second() { RELAY_PORT="$RELAY_SECOND_PORT" RELAY_TLS_PORT=0 "$bin" "$@"; }
cleanup() {
  local ret=$?
  trap - EXIT
  if [[ "${RELAY_EXPORTER_PORT:-}" = 19797 ]]; then "$bin" exporter-down || true; fi
  second api-down || true
  "$bin" api-down || true
  "$bin" worker-down || true
  if ! "$bin" clean-test; then echo "清理失败，保留 $RELAY_NAMESPACE" >&2;exit 1; fi
  exit "$ret"
}
if [[ $1 = ack-scheduling || ( ( $1 = ack-fairness || $1 = billing ) && ${RELAY_EXECUTOR:-} = kubernetes ) ]];then
  export RELAY_TEST_ADMISSION=$1
  export RELAY_TEST_KUBECTL
  RELAY_TEST_KUBECTL=$(command -v "${RELAY_KUBECTL:-kubectl}")
  export RELAY_KUBECTL=$PWD/tests/ack-admission.sh
fi
trap cleanup EXIT
echo "验收空间 $RELAY_NAMESPACE"
export RELAY_URL="http://127.0.0.1:$RELAY_PORT"
if [[ "$1" = worker-routes ]]; then
  # 本套件自行启动跨地址 Worker 和三个 API，必须在默认服务占用端口或创建运行目录前进入。
  export RELAY_EXECUTOR=local RELAY_STATELESS_API=0 RELAY_NODE="${RELAY_NODE:-node-local}"
  export RELAY_PG_PORT="${RELAY_PG_PORT:-15432}" RELAY_REDIS_PORT="${RELAY_REDIS_PORT:-16379}"
  node tests/worker-routes.mjs 8>&-
  exit
fi
"$bin" worker-up 8>&-
"$bin" api-up 8>&-
second api-up 8>&-
case "$1" in
  warm-scale) node tests/warm-scale.mjs ;;
  ssh-policy) unset RELAY_SSH_FILE RELAY_SSH_DUPLICATE; node tests/ssh-policy.mjs; node tests/ssh-web.mjs ;;
  image-cache|image-web|image-version|warm-web|adaptive-pool|warm-elastic|pressure|warm-seed|node-identity|local-startup|local-elastic|ack-vpa|vpa-web) node "tests/$1.mjs" ;;
  ack-oci) node tests/ack-oci.mjs ;;
  ack-first-use)
    cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin relayctl
    node tests/ack-first-use.mjs ;;
  ack-interruption|ack-live|ack-volume|ack-scheduling|ack-idle|ack-governance|ack-fairness|ack-cycles|ack-sources|ack-revoke) node "tests/$1.mjs" ;;
  ack-session) node tests/session.mjs ;;
  ack-recovery) node tests/ack-recovery.mjs ;;
  ack-web) node tests/ack-web.mjs ;;
  ack-ops) node tests/ack-admin.mjs ;;
  ack-scale) node tests/ack-scale.mjs --run ;;
  fast) "$bin" accept ;;
  manual-operations) node tests/manual-operations.mjs ;;
  official-cli)
    npm install --prefix .cache/officialcli --ignore-scripts --no-fund --no-audit @e2b/cli@2.20.0
    node tests/official-cli.mjs ;;
  sts-guide|m2m-guide|late-network|template-api|metrics-guide|logs-guide|logs-web|volume-guide|team-guide|snapshot-guide|file-guide|interpreter-guide|network-sdk|network-web) node "tests/$1.mjs" ;;
  manual-api) node tests/manual-api.mjs ;;
  manual-web) node tests/manual-web.mjs ;;
  manual) E2B_API_KEY="$(cat "$RELAY_STATE/demo.key")" PATH="$PWD/client/target/debug:$PATH" node tests/manual-examples.mjs ;;
  sdk) E2B_API_KEY="$(cat "$RELAY_STATE/demo.key")" node tests/e2b.mjs ;;
  cli) bash tests/cli.sh ;;
  onboarding)
    cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin relayctl
    node tests/onboarding.mjs ;;
  sessions) node tests/session.mjs; node tests/benchmark.mjs ;;
  creation) node tests/creation.mjs; node tests/lifetime.mjs ;;
  bench) node tests/benchmark.mjs ;;
  ops) "$bin" exporter-up 8>&-; node tests/operations.mjs ;;
  web) node tests/browser.mjs; node tests/builds-web.mjs; node tests/filetools-web.mjs; node tests/ack-web.mjs ;;
  oci-web) RELAY_OCI_WEB=1 node tests/oci.mjs ;;
  desktop) node tests/desktop.mjs; node tests/desktop-web.mjs ;;
  append-read|cells|governance|performance|ports|keys|placement|service|desktop-web|oci|soak|scenarios|filetools|budget|mcp|billing|builds|builds-web|chromium|snapshot|shallow|subtasks|hotmount) node "tests/$1.mjs" ;;
  *) echo "未知验收套件 $1" >&2; exit 2 ;;
esac
