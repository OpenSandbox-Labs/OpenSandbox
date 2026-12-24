#!/usr/bin/env bash
# 在已构建的 Ubuntu 源机运行。标准输出含密钥，只能通过受保护的通道传给指定节点。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
state=${OPENSANDBOX_STATE:-$PWD/.state}
fail() { echo "$*" >&2; exit 1; }
[[ ! -t 1 ]] || fail '请将归档流接入 SSH 通道'
[[ -x target/debug/opensandbox && -x .cache/runsc ]] || fail '请先执行 ./opensandbox build'
# 与 rootfs、desktop 构建共享锁，镜像目录和映射文件必须属于同一版本。
exec 9>.cache/setup.lock
flock -s 9
base=$(<.cache/image)
check_image() {
  [[ $1 =~ ^[0-9a-f]{64}$ && -x .cache/images/$1/bin/opensandbox-guest ]] || fail '当前镜像缺失或无效'
}
check_image "$base"
files=(deploy/worker-install.sh target/debug/opensandbox .cache/runsc .cache/image)
desktop=
if [[ -f .cache/desktop/$base ]]; then
  desktop=$(<".cache/desktop/$base")
  check_image "$desktop"
  files+=(".cache/desktop/$base")
fi
if [[ ${OPENSANDBOX_PACK_CACHED:-} != "$base-$desktop" ]]; then
  files+=(".cache/images/$base")
  if [[ -n $desktop ]]; then files+=(".cache/images/$desktop");fi
fi
if [[ ${1:-} == --check ]];then
  for key in pg-user redis-token session.key worker.key; do
    [[ -s $state/$key && ! -L $state/$key ]] || fail "缺少有效的 $key"
  done
  exit 0
fi
# 只复制运行所需文件，避免携带管理员密钥、检查点密钥环和任何租户数据。
private=$(mktemp -d)
trap 'rm -rf -- "$private"' EXIT
mkdir "$private/.state"
for key in pg-user redis-token session.key worker.key; do
  [[ -f $state/$key && -s $state/$key && ! -L $state/$key ]] || fail "缺少有效的 $key"
  install -m 600 "$state/$key" "$private/.state/$key"
done
tar -cf - "${files[@]}" -C "$private" .state | gzip -1
