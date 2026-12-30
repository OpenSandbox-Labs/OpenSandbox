#!/usr/bin/env bash
# 每个大版本从锁定源码重新构建，任何一个阶段失败都不能产生通过标记。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
export PATH="$HOME/.cargo/bin:$PATH"
export TMPDIR="$PWD/.cache" npm_config_cache="$PWD/.cache/npm"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}" CARGO_INCREMENTAL=0
export PYO3_PYTHON="${PYO3_PYTHON:-/usr/bin/python3.12}"
export OPENSANDBOX_LONG=1
mkdir -p .cache/runs
exec 9>"$OPENSANDBOX_STATE/regression.lock"
flock 9
run="$(date -u +%Y%m%dT%H%M%SZ)-$(openssl rand -hex 3)"
report="$PWD/.cache/runs/$run"
mkdir -m 0700 "$report"
# 与验收结果一并保留构建版本，重新生成历史报告时不读取当前分支的版本。
awk -F'"' '/^version = "/ {print $2; exit}' Cargo.toml > "$report/version"
export OPENSANDBOX_REPORT_DIR="$report"
revision="${OPENSANDBOX_TEST_COMMIT:-$(git rev-parse --short HEAD 2>/dev/null || echo archive)}"
start=$SECONDS
failures=()
built=0
printf '验收 %s · %s\n' "$run" "$revision" | tee "$report/summary"
stage() {
  local name="$1" began="$SECONDS"
  shift
  printf '开始 %s\n' "$name"
  if ! "$@" 9>&- >"$report/$name.log" 2>&1; then
    echo "FAIL $name" | tee -a "$report/summary"
    tail -n 16 "$report/$name.log"
    # 构建缺失时不可继续。业务验收各有自己的命名空间，单组失败仍应收齐后续结果。
    if [[ $built == 0 ]]; then exit 1; fi
    failures+=("$name")
    return 0
  fi
  printf 'PASS %s · %s s\n' "$name" "$((SECONDS-began))" | tee -a "$report/summary"
  grep -E '^PASS |^通过 |^test result:' "$report/$name.log" || true
}
# 主回归只在一次性本地签名目录挂载。临时 MinIO 套件各自设置端点，不继承部署桶和密钥。
distribution=$(mktemp -d "$PWD/.cache/regression.XXXXXXXX")
distribution_ns=opensandbox_test_$(openssl rand -hex 6)
unset OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT OPENSANDBOX_REMOTE_WORKER OPENSANDBOX_DRAGONFLY_PROXY
unset OPENSANDBOX_JUICEFS_ROOT
# 不在部署盘上跑配额、盘损坏和回收演练。验收进程沿用测试库凭据，盘由本次目录独占。
export OPENSANDBOX_XFS_ROOT="$distribution/.state/xfs"
export OPENSANDBOX_DISTRIBUTION_MODE=local OPENSANDBOX_DISTRIBUTION_DIR="$distribution/.state/distribution"
export OPENSANDBOX_DISTRIBUTION_SIGNING_KEY="$distribution/key" OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY="$distribution/pub"
cleanup_distribution() {
  OPENSANDBOX_STATE="$distribution/.state" bash deploy/volumes.sh unmount || return 1
  OPENSANDBOX_STATE="$distribution/.state" OPENSANDBOX_NAMESPACE="$distribution_ns" OPENSANDBOX_REMOTE_WORKER=0 \
    bash tests/worker-clean.sh || return 1
  rm -rf --one-file-system -- "$distribution"
}
trap cleanup_distribution EXIT
stage xfs-init env OPENSANDBOX_STATE="$distribution/.state" bash deploy/volumes.sh xfs
stage distribution-init bash deploy/distribution.sh init
stage guest-test cargo test --locked --manifest-path guest/Cargo.toml
stage guest-build bash deploy/build-guest.sh
stage rootfs bash deploy/rootfs.sh
if [[ $(uname -m) = x86_64 && ${OPENSANDBOX_DESKTOP:-1} = 1 ]];then stage desktop-image bash deploy/desktop.sh; fi
stage web-install npm ci --prefix web --ignore-scripts --prefer-offline --no-audit --no-fund
stage web-build npm run --prefix web build
stage server cargo build --locked
# Rust 引擎测试不启动 Worker，先走相同的公共镜像引导与验签挂载。
base=$(<.cache/image)
stage distribution-base target/debug/opensandbox distribution mount public "$base"
if [[ -s .cache/desktop/$base ]]; then
  stage distribution-desktop target/debug/opensandbox distribution mount public "$(<".cache/desktop/$base")"
fi
stage rust-test env OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)" cargo test --bin opensandbox --locked -- --nocapture
test_bin=$(cargo test --locked --bin opensandbox --no-run --message-format=json |
  jq -er 'select(.reason=="compiler-artifact" and .target.name=="opensandbox" and .profile.test and .executable) | .executable')
if [[ -x .cache/runsc-control ]]; then
  stage runsc-control env OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)" cargo test --bin opensandbox --locked runsc_control_interop -- --ignored --nocapture
fi
stage scheduler-index cargo test --locked --test scheduler_index
stage distribution-control cargo test --locked --test distribution-control
stage benchmarks node tests/release/benchmarks.test.mjs
stage benchmark-docs node tests/render-benchmarks.mjs --check
stage distribution-benchmarks node tests/distribution/report.mjs --check
stage incremental-image node tests/incremental-image.mjs
stage lazy-image bash tests/lazy-image.sh
stage clients npm ci --prefix tests --ignore-scripts --prefer-offline --no-audit --no-fund
built=1
stage xfs-quota bash tests/xfs.sh "$test_bin"
stage juicefs bash tests/juicefs.sh "$test_bin"
stage worker-mtls bash tests/worker-mtls.sh
if command -v patchelf >/dev/null && command -v umoci >/dev/null; then stage template-rootfs bash tests/template-rootfs.sh; fi
stage rust-sdk bash tests/accept.sh rust-sdk
stage vscode bash tests/accept.sh vscode
if command -v skopeo >/dev/null && docker buildx version >/dev/null 2>&1; then
  stage template-import bash tests/template-import.sh
  stage template-build bash tests/template-build.sh
  stage template-live bash tests/accept.sh imports
fi
# 本机有服务端工具时，额外在私有网络与挂载命名空间验证最小数据库权限和只读根目录。
if [[ -n $(command -v pg_config) && -n $(command -v redis-server) && -x $(pg_config --bindir)/initdb ]]; then
  stage stateless-api bash tests/stateless-api.sh
else
  echo "未执行 stateless-api，独立专项需要本机 PostgreSQL 和 Redis 工具" | tee -a "$report/summary"
fi
for suite in distribution-web image-cache image-web image-version adaptive-pool warm-elastic warm-web startup-web pressure warm-seed node-identity; do stage "$suite" bash tests/accept.sh "$suite"; done
stage local-elastic bash tests/accept.sh local-elastic
stage local-elastic-web bash tests/accept.sh local-elastic-web
stage first-command bash tests/accept.sh first-command
stage fork-batch bash tests/accept.sh fork-batch
stage local-startup bash tests/accept.sh local-startup
stage checkpoint-keys bash tests/checkpoint-keys.sh
stage minio-checkpoint bash tests/gc-live.sh minio-data
stage pressure-migration bash tests/registry-minio.sh pressure
stage pressure-live env PRESSURE_ROUNDS=2 bash tests/registry-minio.sh pressure-live
stage memory-reclaim bash tests/memory-reclaim.sh
suites=$(bash tests/accept.sh list)
for suite in $suites; do
  # 契约测试会调用一次原版 SDK 全套用例，同时运行文档示例并核对实际使用的方法和路径。
  if [[ "$suite" = sdk ]];then
    stage sdk node tests/protocol.mjs --live
  else
    stage "$suite" bash tests/accept.sh "$suite"
  fi
done
for suite in network-sdk network-meter late-network sts-guide m2m-guide network-web official-cli team-guide template-api snapshot-guide file-guide interpreter-guide volume-guide logs-guide metrics-guide logs-web manual-web manual-api manual-operations; do
  stage "$suite" bash tests/accept.sh "$suite"
done
# 仅在显式启用导入的独立节点执行，基础回归不要求外部仓库或私有凭证。
if [[ ${OPENSANDBOX_IMAGE_IMPORT:-0} == 1 ]]; then
  stage registry bash tests/accept.sh registry
  stage registry-sdk bash tests/accept.sh registry-sdk
  stage registry-minio env LAZY_SDK_TEST=0 bash tests/registry-minio.sh
fi
# 需要独占 NBD 端口和 dm-clone，使用本地生成的私有应用，无需外部镜像仓库。
if [[ ${LAZY_SDK_TEST:-0} =~ ^(1|s3)$ ]]; then stage lazy-sdk bash tests/registry-minio.sh lazy-sdk; fi
stage language bash tests/accept.sh language
stage portal-install npm ci --prefix portal --ignore-scripts --no-audit --no-fund
stage portal-build npm run --prefix portal build
stage manual-reader node tests/manual-reader.mjs
stage release-busy bash tests/accept.sh release-busy
stage identity-decline bash tests/accept.sh identity-decline
stage ops-gaps bash tests/accept.sh ops-gaps
stage onboarding bash tests/accept.sh onboarding
stage creation bash tests/accept.sh creation
stage agent-sessions bash tests/accept.sh sessions
stage browser bash tests/accept.sh web
stage operations bash tests/accept.sh ops
stage monitor bash tests/monitor.sh
stage s3 bash tests/s3.sh
stage fleet bash tests/fleet.sh
stage pool-overcommit bash tests/accept.sh pool-overcommit
stage pool-policy-web bash tests/accept.sh pool-policy-web
for suite in pool-pressure pressure-admission sleep-policy pressure-guard sandbox-memory-limit share-v19; do stage "$suite" bash tests/accept.sh "$suite"; done
stage scheduling bash tests/fleet.sh scheduling
stage isolation bash tests/isolation.sh web
stage recovery bash tests/recovery.sh
if [[ -d /run/systemd/system && $(cat /proc/1/comm) == systemd ]];then stage systemd bash tests/systemd.sh;fi
stage disaster bash tests/disaster.sh
trap - EXIT
stage distribution-clean cleanup_distribution
if (( ${#failures[@]} ));then
  printf '未通过 · %s · %s s · %s\n' "$revision" "$((SECONDS-start))" "${failures[*]}" | tee -a "$report/summary"
  exit 1
fi
printf '全部通过 · %s · %s s\n' "$revision" "$((SECONDS-start))" | tee -a "$report/summary"
ln -sfn "$run" .cache/runs/latest-passed
