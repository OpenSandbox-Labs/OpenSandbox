#!/usr/bin/env bash
# 在已构建的 Ubuntu 源机运行。标准输出含密钥，只能通过受保护的通道传给指定节点。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
state=${OPENSANDBOX_STATE:-$PWD/.state}
fail() { echo "$*" >&2; exit 1; }
[[ ${1:-} == --check || ! -t 1 ]] || fail '请将归档流接入 SSH 通道'
[[ -x target/debug/opensandbox && -x .cache/runsc ]] || fail '请先执行 ./opensandbox build'
# 与构建共享锁，基础镜像和桌面镜像的摘要映射必须属于同一版本。
exec 9>.cache/setup.lock
flock -s 9
base=$(<.cache/image)
[[ $base =~ ^[0-9a-f]{64}$ ]] || fail '基础镜像摘要无效'
files=(deploy/worker-install.sh deploy/distribution.sh deploy/volumes.sh deploy/compose/juicefs-client.sh target/debug/opensandbox .cache/runsc .cache/image)
if [[ -x .cache/runsc-control ]]; then files+=(.cache/runsc-control); fi
images=("$base")
if [[ -f .cache/desktop/$base ]]; then
  desktop=$(<".cache/desktop/$base")
  [[ $desktop =~ ^[0-9a-f]{64}$ ]] || fail '桌面镜像摘要无效'
  images+=("$desktop")
  files+=(".cache/desktop/$base")
fi
public_key=${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-/etc/opensandbox/distribution.pub}
openssl pkey -pubin -in "$public_key" -noout || fail '需要分发签名公钥'
# 与宿主 Worker 的默认值保持一致。仅无源站的离线归档需要自带完整包。
mode=${OPENSANDBOX_DISTRIBUTION_MODE:-lazy}
[[ $mode == lazy || $mode == local ]] || fail 'OPENSANDBOX_DISTRIBUTION_MODE 必须为 local 或 lazy'
link=${OPENSANDBOX_LINK_MBPS:-}
zone=${OPENSANDBOX_DISTRIBUTION_ZONE:-}
[[ -z $link || ( $link =~ ^[1-9][0-9]{0,6}$ && $link -le 1000000 ) ]] || fail '链路带宽应为 1 至 1000000 Mbps 的整数'
[[ -z $zone || $zone =~ ^[a-zA-Z0-9._-]{1,64}$ ]] || fail '分发可用区无效'
proxy=${OPENSANDBOX_DRAGONFLY_PROXY:-}
[[ -z $proxy || $proxy == http://127.0.0.1:65001 ]] || fail 'P2P 需要连接本机 dfdaemon'
keys=(pg-user redis-token session.key worker.key)
size=${OPENSANDBOX_XFS_SIZE_GIB:-64}
[[ $size =~ ^[1-9][0-9]{0,4}$ ]] || fail 'XFS 初始容量无效'
juicefs=0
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
  # 共享卷的对象存储配置保存在独立元数据库里，远端不接收 MinIO 管理员和格式化凭据。
  if [[ -n ${OPENSANDBOX_JUICEFS_ROOT:-} ]]; then
    [[ $endpoint == http://127.0.0.1:39000 ]] || fail '自动纳管 JuiceFS 需要 Compose 回环制品端点'
    juicefs=1
    keys+=(juicefs-pg)
  fi
else
  # 离线节点只能用完整包。按验签通过的公开清单选取文件，不复制租户域、挂载点、设备或密钥。
  mode=${OPENSANDBOX_DISTRIBUTION_MODE:-local}
  [[ $mode == local && -z $proxy ]] || fail '按需加载和 P2P 需要配置制品服务'
  distribution=${OPENSANDBOX_DISTRIBUTION_DIR:-$state/distribution}
  files+=(-C "$distribution")
  objects=()
  for image in "${images[@]}"; do
    manifest=$(RUST_LOG=off target/debug/opensandbox distribution verify-packs public "$image") || fail '请先发布内置签名镜像'
    paths=$(jq -er '"metadata/\(.metadata).cfs", (.packs[] | "verity/\(.verity).verity", "packs/\(.id).erofs")' <<<"$manifest")
    files+=("scoped/public/manifests/$image.json")
    while IFS= read -r path; do
      [[ $path =~ ^(metadata|verity|packs)/[0-9a-f]{64}\.(cfs|verity|erofs)$ ]] || fail '签名包路径无效'
      rel=scoped/public/$path
      [[ -f $distribution/$rel && ! -L $distribution/$rel ]] || fail "缺少完整镜像包 $rel"
      objects+=("$rel")
    done <<<"$paths"
  done
  # 桌面和基础镜像通常复用同一个包，归档里每个路径只能出现一次。
  while IFS= read -r rel; do files+=("$rel"); done < <(printf '%s\n' "${objects[@]}" | sort -u)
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
# 公钥重新编码，避免 PEM 文件中拼接的私钥随包外泄。所有路径均为远端路径。
openssl pkey -pubin -in "$public_key" -pubout -out "$private/.state/distribution.pub"
cat > "$private/.state/artifacts.env" <<EOF
OPENSANDBOX_DISTRIBUTION_MODE=$mode
OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution
OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=/opt/opensandbox-worker/.state/distribution.pub
OPENSANDBOX_XFS_ROOT=/opt/opensandbox-worker/.state/xfs
OPENSANDBOX_XFS_SIZE_GIB=$size
EOF
if (( juicefs )); then echo OPENSANDBOX_JUICEFS_ROOT=/opt/opensandbox-worker/.state/juicefs >> "$private/.state/artifacts.env"; fi
if [[ -n $endpoint ]]; then
  printf 'OPENSANDBOX_ARTIFACT_ENDPOINT=%s\nOPENSANDBOX_ARTIFACT_BUCKET=%s\n' "$endpoint" "$bucket" >> "$private/.state/artifacts.env"
fi
if [[ -n $link ]]; then echo "OPENSANDBOX_LINK_MBPS=$link" >> "$private/.state/artifacts.env"; fi
if [[ -n $zone ]]; then echo "OPENSANDBOX_DISTRIBUTION_ZONE=$zone" >> "$private/.state/artifacts.env"; fi
if [[ -n $proxy ]]; then echo OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 >> "$private/.state/artifacts.env"; fi
tar -cf - "${files[@]}" -C "$private" .state | gzip -1
