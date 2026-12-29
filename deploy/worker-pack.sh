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
  [[ $1 =~ ^[0-9a-f]{64}$ && -x .cache/images/$1/bin/opensandbox-guest && -s .cache/oci/$1/index.json ]] || fail '当前镜像缺失或无效'
}
check_image "$base"
files=(deploy/worker-install.sh target/debug/opensandbox .cache/runsc .cache/image)
if [[ -x .cache/runsc-control ]]; then files+=(.cache/runsc-control); fi
desktop=
if [[ -f .cache/desktop/$base ]]; then
  desktop=$(<".cache/desktop/$base")
  check_image "$desktop"
  files+=(".cache/desktop/$base")
fi
distribution=${OPENSANDBOX_DISTRIBUTION_DIR:-}
proxy=${OPENSANDBOX_DRAGONFLY_PROXY:-}
if [[ -n $proxy ]]; then
  [[ -n $distribution && $proxy == http://127.0.0.1:65001 ]] || fail 'P2P 需要启用分发并连接本机 dfdaemon'
fi
if [[ -n $distribution ]]; then
  # 参数写入 systemd EnvironmentFile，限制为运行时支持的带宽和单行可用区标识。
  link=${OPENSANDBOX_LINK_MBPS:-}
  zone=${OPENSANDBOX_DISTRIBUTION_ZONE:-}
  [[ -z $link || ( $link =~ ^[1-9][0-9]{0,6}$ && $link -le 1000000 ) ]] || fail '链路带宽应为 1 至 1000000 Mbps 的整数'
  [[ -z $zone || $zone =~ ^[a-zA-Z0-9._-]{1,64}$ ]] || fail '分发可用区无效'
  files+=(deploy/distribution.sh)
  public_key=${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-/etc/opensandbox/distribution.pub}
  openssl pkey -pubin -in "$public_key" -noout || fail '需要分发签名公钥'
fi
keys=(pg-user redis-token session.key worker.key)
endpoint=${OPENSANDBOX_ARTIFACT_ENDPOINT:-}
bucket=${OPENSANDBOX_ARTIFACT_BUCKET:-opensandbox}
if [[ -n $endpoint ]]; then
  # 纳管包只携带摘要和桶级凭据，回环端点经现有 SSH 通道访问。
  if [[ $endpoint =~ ^http://127\.0\.0\.1:([1-9][0-9]{0,4})$ ]]; then
    (( BASH_REMATCH[1] <= 65535 )) || fail '端口无效'
    endpoint=http://127.0.0.1:39000
  else
    [[ $endpoint =~ ^https://[A-Za-z0-9.-]+(:[0-9]{1,5})?$ ]] || fail '远程制品服务需要 HTTPS 或本机回环端口'
  fi
  [[ $bucket =~ ^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$ ]] || fail '桶名称无效'
  keys+=(artifact-access artifact-secret)
elif [[ ${OPENSANDBOX_PACK_CACHED:-} != "$base-$desktop" ]]; then
  files+=(".cache/images/$base" ".cache/oci/$base")
  if [[ -n $desktop ]]; then files+=(".cache/images/$desktop" ".cache/oci/$desktop");fi
fi
if [[ ${1:-} == --check ]];then
  for key in "${keys[@]}"; do
    [[ -s $state/$key && ! -L $state/$key ]] || fail "缺少有效的 $key"
  done
  exit 0
fi
# 只复制运行所需文件，避免携带管理员密钥、检查点密钥环和任何租户数据。
private=$(mktemp -d)
trap 'rm -rf -- "$private"' EXIT
mkdir "$private/.state"
for key in "${keys[@]}"; do
  [[ -f $state/$key && -s $state/$key && ! -L $state/$key ]] || fail "缺少有效的 $key"
  install -m 600 "$state/$key" "$private/.state/$key"
done
# 切回本地模式时也要覆盖旧配置。
: > "$private/.state/artifacts.env"
if [[ -n $endpoint ]]; then
  printf 'OPENSANDBOX_ARTIFACT_ENDPOINT=%s\nOPENSANDBOX_ARTIFACT_BUCKET=%s\n' "$endpoint" "$bucket" > "$private/.state/artifacts.env"
fi
if [[ -n $distribution ]]; then
  # 远端固定使用 root 私有路径，避免把源机路径或环境变量原样带入 systemd。
  # 重新编码公钥，防止将拼接在 PEM 文件中的签名私钥送到 Worker。
  openssl pkey -pubin -in "$public_key" -pubout -out "$private/.state/distribution.pub"
  echo OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=/opt/opensandbox-worker/.state/distribution.pub >> "$private/.state/artifacts.env"
  echo OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution >> "$private/.state/artifacts.env"
  if [[ -n $link ]]; then echo "OPENSANDBOX_LINK_MBPS=$link" >> "$private/.state/artifacts.env"; fi
  if [[ -n $zone ]]; then echo "OPENSANDBOX_DISTRIBUTION_ZONE=$zone" >> "$private/.state/artifacts.env"; fi
  if [[ -n $proxy ]]; then echo OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 >> "$private/.state/artifacts.env"; fi
fi
tar -cf - "${files[@]}" -C "$private" .state | gzip -1
