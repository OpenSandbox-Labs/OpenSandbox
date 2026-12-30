#!/usr/bin/env bash
# 仅在独立测试栈中验证空盘节点，无需新建 SSH 账号或修改 systemd。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ ${COMPOSE_PROJECT_NAME:-} == osci* ]]
case ${1:-online} in
  online) [[ $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]] ;;
  offline) unset OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT OPENSANDBOX_ARTIFACT_BUCKET ;;
  *) exit 2 ;;
esac
# 与发布机同宿主，用独立的本地分发目录验证完整签名包，不占用 NBD。
export OPENSANDBOX_DISTRIBUTION_MODE=local
unset OPENSANDBOX_JUICEFS_ROOT
cleanup_script=$PWD/tests/worker-clean.sh
tmp=$(mktemp -d "$PWD/.cache/empty-worker.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
bash deploy/worker-pack.sh | tar -C "$tmp" -xz
base=$(<.cache/image)
[[ $base =~ ^[0-9a-f]{64}$ ]]
cmp .cache/image "$tmp/.cache/image"
if [[ -f .cache/desktop/$base ]]; then
  cmp ".cache/desktop/$base" "$tmp/.cache/desktop/$base"
fi
cd "$tmp"
[[ ! -e .cache/images && ! -e .cache/oci && ! -e .state/admin.key && ! -e .state/distribution.key ]]
test -s .state/distribution.pub
grep -Fxq 'OPENSANDBOX_DISTRIBUTION_MODE=local' .state/artifacts.env
if [[ ${1:-online} == offline ]]; then
  [[ ! -e .state/artifact-access && ! -e .state/artifact-secret && -d scoped/public ]]
  if grep -q '^OPENSANDBOX_ARTIFACT_' .state/artifacts.env; then exit 1; fi
  mkdir .state/distribution
  mv scoped .state/distribution/
else
  [[ ! -e scoped && ! -e .state/distribution ]]
  grep -Fxq 'OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:39000' .state/artifacts.env
fi
# 同机直连本套测试栈，避免与真实纳管节点争用隧道端口。
export OPENSANDBOX_STATE=$tmp/.state OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_WORKER_PORT=43157 OPENSANDBOX_NODE=node-empty
unset OPENSANDBOX_DISTRIBUTION_SIGNING_KEY OPENSANDBOX_CONFIG_DIR
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
export OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_DISTRIBUTION_DIR=$tmp/.state/distribution
export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$tmp/.state/distribution.pub
bin=$tmp/target/debug/opensandbox
cleanup() {
  "$bin" worker-down
  "$bin" clean-test
  bash deploy/volumes.sh unmount
  bash "$cleanup_script"
  rm -rf --one-file-system -- "$tmp"
}
trap cleanup EXIT
bash deploy/volumes.sh xfs
"$bin" worker-up
check_image() {
  local dir=$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public image=$1 pack device manifest
  [[ $image =~ ^[0-9a-f]{64}$ && -s $dir/manifests/$image.json ]]
  findmnt -n --mountpoint "$dir/roots/$image" -t overlay -O ro >/dev/null
  test -x "$dir/roots/$image/$2"
  # 逐包核对只读 EROFS 的底层校验状态，避免只读到清单或旧根目录就判定通过。
  manifest=$(RUST_LOG=off "$bin" distribution verify-packs public "$image")
  jq -e '.packs | length > 0' <<<"$manifest" >/dev/null
  while read -r pack; do
    [[ -s $dir/packs/$pack.erofs && ! -e $dir/devices/$pack/nbd && ! -e $dir/devices/$pack/bitmap ]]
    device=$(findmnt -n --mountpoint "$dir/mounts/$pack" -t erofs -O ro -o SOURCE | awk '{print $1}')
    [[ $(dmsetup status "$device" | awk '{print $3, $4}') == 'verity V' ]]
  done < <(jq -r '.packs[].id' <<<"$manifest")
}
images=基础镜像
check_image "$base" bin/opensandbox-guest
if [[ -f .cache/desktop/$base ]]; then
  check_image "$(<".cache/desktop/$base")" usr/bin/opensandbox-desktop
  images+=和桌面镜像
fi
[[ ! -e .cache/images && ! -e .cache/oci ]]
if [[ ${1:-online} == offline ]]; then
  echo 'PASS 离线 Worker 无对象存储凭据，仅凭签名包和公钥挂载只读镜像'
else
  echo "PASS 空盘节点通过对象存储下载${images}的签名包"
fi
