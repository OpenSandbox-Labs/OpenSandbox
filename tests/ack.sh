#!/usr/bin/env bash
# 已安装 Kubernetes 的真实回归。每组用独立租户、数据库 schema 和 Redis 前缀，共用一套已发布的 Pod 环境。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export RELAY_STATE="${RELAY_STATE:-$PWD/.state}"
export PATH="$PWD/.cache/tools/bin:$HOME/.cargo/bin:$PATH" TMPDIR="$PWD/.cache"
. deploy/ack/env.sh
[[ ${RELAY_EXECUTOR:-} == kubernetes && -s ${KUBECONFIG:-} && -x target/debug/relay ]] || {
  echo '请先通过 bash install.sh ack 部署或显式指定测试控制器配置' >&2
  exit 2
}
: "${RELAY_K8S_NAMESPACE:?请选择沙箱命名空间}"
export npm_config_cache="$PWD/.cache/npm"
export RELAY_TEST_BASE=${RELAY_TEST_BASE:-21500} RELAY_LONG=1 CARGO_INCREMENTAL=0
export RELAY_KUBECTL=${RELAY_KUBECTL:-kubectl}
export RELAY_ACK_RESIZE_IMAGE=${RELAY_ACK_RESIZE_IMAGE:-${RELAY_K8S_BOOTSTRAP_IMAGE:-}}
export RELAY_ACK_SCALE_CONCURRENCY=${RELAY_ACK_SCALE_CONCURRENCY:-6}
export RELAY_ACK_SCALE_REQUIRE_429=${RELAY_ACK_SCALE_REQUIRE_429:-1}
run="ack-$(date -u +%Y%m%dT%H%M%SZ)-$(openssl rand -hex 3)"
export RELAY_REPORT_DIR="${RELAY_REPORT_DIR:-$PWD/.cache/runs}/$run"
mkdir -p "$RELAY_REPORT_DIR"
exec 6>"$RELAY_STATE/ack-tests.lock"
flock 6
summary=$RELAY_REPORT_DIR/summary
printf 'ACK 验收 %s · %s\n' "$run" "${RELAY_TEST_COMMIT:-archive}" |tee "$summary"
group(){
  local name=$1
  case "$name" in
    ack-publish) bash tests/ack-publish.sh --run ;;
    ack-resize) bash tests/ack-resize.sh ;;
    ack-doctor) bash tests/ack-doctor.sh ;;
    ack-monitor) bash tests/monitor.sh ;;
    # 同一批次用原版 SDK 执行文档示例、明确拒绝项与所有已声明路由，避免只在单机校对契约。
    sdk) node tests/protocol.mjs --live ;;
    ack-recovery) RELAY_K8S_SPREAD_RESTORE=${RELAY_ACK_REQUIRE_CROSS_NODE:-0} bash tests/accept.sh "$name" ;;
    ack-scale)
      if [[ -z ${RELAY_K8S_NODEPOOL:-} ]];then
        # 只在已有活跃专用池唯一时自动识别。缩零时由安装配置提供池 ID。
        RELAY_K8S_NODEPOOL=$("$RELAY_KUBECTL" get nodes -l relay.io/runtime=gvisor -o json |
          jq -er '[.items[].metadata.labels["alibabacloud.com/nodepool-id"]]|unique|select(length==1)|.[0]//empty') || {
          echo '请设置 RELAY_K8S_NODEPOOL' >&2; return 1;
        }
        export RELAY_K8S_NODEPOOL
      fi
      bash tests/accept.sh "$name" ;;
    *) bash tests/accept.sh "$name" ;;
  esac
}
all=(ack-first-use ack-session ack-idle ack-recovery ack-live ack-interruption ack-volume ack-scale ack-web ack-ops ack-oci
     ack-governance ack-fairness ack-scheduling ack-sources ack-revoke ack-cycles
     hotmount subtasks sdk network-sdk late-network sts-guide m2m-guide network-web official-cli team-guide template-api snapshot-guide file-guide interpreter-guide volume-guide logs-guide metrics-guide logs-web manual-operations cli cells filetools mcp ports service keys budget billing creation snapshot builds warm-scale)
[[ ! -x ".cache/images/$(cat .cache/image)/opt/browser/chrome-headless-shell" ]] || all+=(chromium)
[[ ! -f ".cache/desktop/$(cat .cache/image)" ]] || all+=(desktop)
all+=(ack-resize ack-publish ack-monitor ack-doctor)
[[ ${RELAY_VPA:-0} != 1 ]] || all+=(ack-vpa vpa-web)
chosen=("${all[@]}")
label=全量
if (( $# ));then
  chosen=("$@")
  label=专项
  for name in "${chosen[@]}";do
    [[ " ${all[*]} " == *" $name "* && $name =~ ^[a-z0-9-]+$ ]] || exit 2
  done
fi
failures=()
start=$SECONDS
for suite in "${chosen[@]}";do
  began=$SECONDS
  echo "开始 $suite"
  if group "$suite" 6>&- >"$RELAY_REPORT_DIR/$suite.log" 2>&1; then
    printf 'PASS %s · %d s\n' "$suite" "$((SECONDS-began))" |tee -a "$summary"
  else
    failures+=("$suite")
    printf 'FAIL %s · %d s\n' "$suite" "$((SECONDS-began))" |tee -a "$summary"
  fi
done
printf '%s · 总计 %s 组 · 未通过 %s 组 · %s s\n' "$label" "${#chosen[@]}" "${#failures[@]}" "$((SECONDS-start))"|tee -a "$summary"
(( ${#failures[@]} == 0 ))
