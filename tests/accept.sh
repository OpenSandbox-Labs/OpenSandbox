#!/usr/bin/env bash
# 仅在独立 schema、Redis 前缀、执行节点根目录和监听端口上验收。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
# 每套用例独享 schema，避免上个套件的余额、配额或登录策略影响下个套件。
core=(setup fast sdk fork sharing density state-cost lineage append-read governance performance ports keys placement catalog-rollout template-online native-sdk elastic-forecast worker-routes ssh-policy mcp cells service private-network filetools builds budget billing cli warm-scale snapshot shallow subtasks hotmount volume-scheduling retain-volume scenarios soak oci-web)
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-$OPENSANDBOX_STATE/distribution}"
if [[ -s .cache/image ]]; then
  image=$(<.cache/image)
  [[ $image =~ ^[a-f0-9]{64}$ ]] || { echo '基础镜像摘要无效' >&2; exit 2; }
  view=$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public/roots/$image
  # list 不启动 Worker。首次构建还未挂载时沿用 rootfs.sh 的构建条件，避免漏验 Chromium。
  if [[ -x "$view/opt/browser/chrome-headless-shell" ]] ||
    { [[ $(uname -m) == x86_64 && ${OPENSANDBOX_BROWSER:-1} == 1 ]] && ! mountpoint -q "$view"; }; then core+=(chromium); fi
  if [[ -f ".cache/desktop/$image" ]]; then core+=(desktop); fi
fi
case "${1:-all}" in
  list) printf '%s\n' "${core[@]}"; exit ;;
  all) for suite in "${core[@]}"; do bash tests/accept.sh "$suite"; done; exit ;;
esac
bash deploy/volumes.sh xfs
# SSH 安装会改写目标机的 systemd 服务，必须单独指定可销毁的目标，不加入 all。
if [[ "$1" = ssh-fleet ]]; then
  [[ -n "${OPENSANDBOX_SSH_FILE:-}" && -n "${OPENSANDBOX_DISPOSABLE_SSH_IP:-}" ]] || {
    echo "请提供专用可销毁 Worker 的 SSH 文件及独立确认的 IPv4 地址" >&2; exit 2;
  }
  export OPENSANDBOX_EXECUTOR=local OPENSANDBOX_STATELESS_API=0
  unset OPENSANDBOX_SSH_DUPLICATE OPENSANDBOX_SSH_TEST_POOL OPENSANDBOX_SSH_NODE
fi
export OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)"
export OPENSANDBOX_PORT=19787 OPENSANDBOX_WORKER_PORT=19790 OPENSANDBOX_TLS_PORT=19443 OPENSANDBOX_SECOND_PORT=19789 OPENSANDBOX_TEST_SMTP=19793
# 分支回归使用不同端口段。共享同一执行节点时仍按状态目录互斥。
if [[ -n "${OPENSANDBOX_TEST_BASE:-}" ]];then
  [[ "$OPENSANDBOX_TEST_BASE" =~ ^[1-5][0-9]{4}$ ]] || exit 2
  export OPENSANDBOX_PORT=$OPENSANDBOX_TEST_BASE OPENSANDBOX_WORKER_PORT=$((OPENSANDBOX_TEST_BASE+1)) OPENSANDBOX_TLS_PORT=$((OPENSANDBOX_TEST_BASE+2))
  export OPENSANDBOX_SECOND_PORT=$((OPENSANDBOX_TEST_BASE+3)) OPENSANDBOX_TEST_SMTP=$((OPENSANDBOX_TEST_BASE+4))
fi
if [[ "${1:-all}" = ops ]]; then
  export OPENSANDBOX_ONCALL_PORT=19796 OPENSANDBOX_OTLP_PORT=19796 OPENSANDBOX_ESCALATE_SECONDS=6 OPENSANDBOX_EXPORTER_PORT=19797
fi
exec 8>"$OPENSANDBOX_STATE/accept.lock"
flock 8
bin=$PWD/target/debug/opensandbox
second() { OPENSANDBOX_PORT="$OPENSANDBOX_SECOND_PORT" OPENSANDBOX_TLS_PORT=0 "$bin" "$@"; }
cleanup() {
  local ret=$?
  trap - EXIT
  if [[ "${OPENSANDBOX_EXPORTER_PORT:-}" = 19797 ]]; then "$bin" exporter-down || true; fi
  second api-down || true
  "$bin" api-down || true
  "$bin" worker-down || true
  if ! "$bin" clean-test; then echo "清理失败，保留 $OPENSANDBOX_NAMESPACE" >&2;exit 1; fi
  exit "$ret"
}
trap cleanup EXIT
echo "验收空间 $OPENSANDBOX_NAMESPACE"
export OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
if [[ "$1" = worker-routes ]]; then
  # 本套件自行启动跨地址 Worker 和三个 API，必须在默认服务占用端口或创建运行目录前进入。
  export OPENSANDBOX_EXECUTOR=local OPENSANDBOX_STATELESS_API=0 OPENSANDBOX_NODE="${OPENSANDBOX_NODE:-node-local}"
  export OPENSANDBOX_PG_PORT="${OPENSANDBOX_PG_PORT:-15432}" OPENSANDBOX_REDIS_PORT="${OPENSANDBOX_REDIS_PORT:-16379}"
  node tests/worker-routes.mjs 8>&-
  exit
fi
"$bin" worker-up 8>&-
export OPENSANDBOX_TEST_BROWSER=0
if [[ -n ${view:-} && -x "$view/opt/browser/chrome-headless-shell" ]]; then OPENSANDBOX_TEST_BROWSER=1; fi
"$bin" api-up 8>&-
second api-up 8>&-
case "$1" in
  warm-scale) node tests/warm-scale.mjs ;;
  ssh-fleet) bash tests/ssh-fleet.sh ;;
  ssh-policy) unset OPENSANDBOX_SSH_FILE OPENSANDBOX_SSH_DUPLICATE; node tests/ssh-policy.mjs; node tests/ssh-web.mjs ;;
  startup-benchmark) E2B_API_KEY="$(cat "$OPENSANDBOX_STATE/demo.key")" node tests/startup-benchmark.mjs ;;
  worker-upgrade) node tests/worker-upgrade.mjs ;;
  fork|fork-batch|lineage|image-cache|image-web|image-version|startup-web|warm-web|adaptive-pool|warm-elastic|pressure|warm-seed|node-identity|lazy-sdk|inline-startup|first-command|startup-v16|local-startup|local-elastic|local-elastic-web) node "tests/$1.mjs" ;;
  setup|language|identity-decline|ops-gaps|release-busy) node "tests/$1.mjs" ;;
  registry-policy) node tests/registry-policy.mjs; node tests/registry-policy-web.mjs ;;
  registry-sdk) bash tests/registry-sdk.sh ;;
  registry) node tests/registry.mjs; node tests/registry-web.mjs ;;
  density|density-v19|state-cost|startup-burst|sharing|share-v19|sleep-policy|pressure-admission|pool-pressure|pressure-guard|sandbox-memory-limit) node "tests/$1.mjs" ;;
  fast) "$bin" accept ;;
  distribution-web) node tests/distribution-web.mjs --live ;;
  manual-operations) node tests/manual-operations.mjs ;;
  official-cli)
    npm install --prefix .cache/officialcli --ignore-scripts --no-fund --no-audit @e2b/cli@2.20.0
    node tests/official-cli.mjs ;;
  sts-guide|m2m-guide|transparent|network-meter|late-network|template-api|metrics-guide|logs-guide|logs-web|volume-guide|team-guide|snapshot-guide|file-guide|interpreter-guide|network-sdk|network-web) node "tests/$1.mjs" ;;
  manual-api) node tests/manual-api.mjs ;;
  manual-web) node tests/manual-web.mjs ;;
  manual) E2B_API_KEY="$(cat "$OPENSANDBOX_STATE/demo.key")" PATH="$PWD/client/target/debug:$PATH" node tests/manual-examples.mjs ;;
  endurance) node tests/endurance.mjs ;;
  mtls) bash tests/mtls.sh ;;
  git-private) node tests/sdk/git-private.mjs ;;
  native-sdk) bash tests/sdk-live.sh ;;
  sdk) E2B_API_KEY="$(cat "$OPENSANDBOX_STATE/demo.key")" node tests/e2b.mjs ;;
  pool-overcommit|pool-policy-web) node "tests/$1.mjs" ;;
  imports) node tests/import-live.mjs ;;
  vscode) node tests/vscode-local.mjs; node tests/vscode.mjs ;;
  rust-sdk) E2B_API_KEY="$(cat "$OPENSANDBOX_STATE/demo.key")" cargo test --locked --manifest-path sdk/rust/Cargo.toml --test live -- --ignored ;;
  cli) bash tests/cli.sh; node tests/diagnostics.mjs ;;
  onboarding)
    cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin opensandboxctl
    node tests/onboarding.mjs ;;
  sessions) node tests/session.mjs; node tests/benchmark.mjs ;;
  creation) node tests/creation.mjs; node tests/lifetime.mjs ;;
  bench) node tests/benchmark.mjs ;;
  ops) "$bin" exporter-up 8>&-; node tests/operations.mjs ;;
  web) node tests/browser.mjs; node tests/builds-web.mjs; node tests/filetools-web.mjs ;;
  oci-web) OPENSANDBOX_OCI_WEB=1 node tests/oci.mjs ;;
  desktop) node tests/desktop.mjs; node tests/desktop-web.mjs ;;
  append-read|cells|governance|performance|ports|keys|placement|catalog-rollout|template-online|elastic-forecast|service|private-network|desktop-web|oci|soak|scenarios|filetools|budget|mcp|billing|builds|builds-web|chromium|snapshot|shallow|subtasks|hotmount|volume-scheduling|retain-volume) node "tests/$1.mjs" ;;
  *) echo "未知验收套件 $1" >&2; exit 2 ;;
esac
