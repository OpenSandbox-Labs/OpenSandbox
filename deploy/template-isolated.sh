#!/usr/bin/env bash
set -euo pipefail
umask 077
context=$1 name=$2 platform=$3 tmp=$4
# 运维预置独立 rootless BuildKit，禁止回退到宿主 Docker 或默认 builder。
: "${OPENSANDBOX_BUILDKIT_ADDR:?需指定专用 rootless BuildKit Unix socket}"
addr=$OPENSANDBOX_BUILDKIT_ADDR
[[ $addr == unix:///* && -S ${addr#unix://} && $(stat -c %u "${addr#unix://}") != 0 ]] || exit 2
# 私库认证由 buildctl 的 Docker 凭据会话提供，绝不作为 Dockerfile 参数。
args=()
if [[ -n ${OPENSANDBOX_BUILD_CACHE:-} ]]; then
  [[ $OPENSANDBOX_BUILD_CACHE =~ ^[a-zA-Z0-9._:/-]+$ ]] || exit 2
  args+=(--import-cache "type=registry,ref=$OPENSANDBOX_BUILD_CACHE" --export-cache "type=registry,ref=$OPENSANDBOX_BUILD_CACHE,mode=max")
fi
buildctl --addr "$addr" build --frontend dockerfile.v0 --local context="$context" --local dockerfile="$context" \
  --opt platform="$platform" "${args[@]}" --output "type=oci,tar=false,dest=$tmp/layout"
OPENSANDBOX_ATTEST=1 "$PWD/target/debug/opensandbox" template-import --rootfs "$tmp/layout" "$name" "$platform"
