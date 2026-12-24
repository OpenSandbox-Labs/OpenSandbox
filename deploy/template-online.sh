#!/usr/bin/env bash
set -euo pipefail
umask 077
work=$1 job=$2 bin=$3
: "${OPENSANDBOX_BUILDKIT_ADDR:?需要专用 rootless BuildKit}"
: "${OPENSANDBOX_SIGN_KEY:?需要签名密钥}" "${OPENSANDBOX_VERIFY_KEY:?需要验签公钥}"
addr=$OPENSANDBOX_BUILDKIT_ADDR
socket=${addr#unix://}
[[ $addr == unix:///* && -S $socket && ! -L $socket && $(stat -c %u "$socket") != 0 ]] || exit 2
case $(uname -m) in
  x86_64) platform=linux/amd64 ;;
  aarch64) platform=linux/arm64 ;;
  *) exit 2 ;;
esac
# 在线任务不传递宿主凭据、缓存、代理或签名变量。只将两个临时目录作为构建输入。
# 上层临时目录仍为 0700，镜像里的普通文件需要允许沙箱 UID 1000 读取。
chmod -R u=rwX,go=rX "$work/context"
mkdir "$work/frontend" "$work/home"
mv "$work/Dockerfile" "$work/frontend/"
env -i PATH="$PATH" HOME="$work/home" DOCKER_CONFIG="$work/home" buildctl --addr "$addr" build \
  --frontend dockerfile.v0 --local context="$work/context" --local dockerfile="$work/frontend" \
  --opt platform="$platform" --no-cache --output "type=oci,tar=false,dest=$work/layout" >&2
OPENSANDBOX_PRIVATE_BUILD=1 OPENSANDBOX_ATTEST=1 "$bin" template-import --rootfs "$work/layout" "$job" "$platform"
