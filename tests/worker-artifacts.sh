#!/usr/bin/env bash
# 仅在独立测试栈中验证空盘节点，无需新建 SSH 账号或修改 systemd。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ ${COMPOSE_PROJECT_NAME:-} == osci* && $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]]
tmp=$(mktemp -d "$PWD/.cache/empty-worker.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
bash deploy/worker-pack.sh | tar -C "$tmp" -xz
cd "$tmp"
[[ ! -e .cache/images && ! -e .cache/oci && ! -e .state/admin.key ]]
grep -Fxq 'OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:39000' .state/artifacts.env
# 同机直连本套测试栈，避免与真实纳管节点争用隧道端口。
export OPENSANDBOX_STATE=$tmp/.state OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_WORKER_PORT=43157 OPENSANDBOX_NODE=node-empty
bin=$tmp/target/debug/opensandbox
cleanup() {
  "$bin" worker-down && "$bin" clean-test && rm -rf -- "$tmp"
}
trap cleanup EXIT
"$bin" worker-up
base=$(cat .cache/image)
test -x ".cache/images/$base/bin/opensandbox-guest"
if [[ -f .cache/desktop/$base ]]; then
  test -x ".cache/images/$(cat ".cache/desktop/$base")/usr/bin/opensandbox-desktop"
fi
echo 'PASS 空盘节点通过对象存储下载基础镜像和桌面镜像'
