#!/usr/bin/env bash
set -euo pipefail
umask 077
if [[ $# -lt 3 || $# -gt 4 || ( $1 != --trust-context && $1 != --isolated ) ]]; then
  echo '用法  ./opensandbox template-build --trust-context|--isolated 本地目录 模板名 [linux/amd64|linux/arm64]' >&2
  exit 2
fi
[[ -n $2 ]] || exit 2
context=$(cd -- "$2" && pwd -P)
[[ -d $context && -f $context/Dockerfile && ! -L $context/Dockerfile ]] ||
  { echo '本地目录需要普通文件 Dockerfile' >&2; exit 2; }
platform=${4:-linux/amd64}
case "$platform" in
  linux/amd64|linux/arm64) ;;
  *) echo '只支持 linux/amd64 或 linux/arm64' >&2; exit 2 ;;
esac
command -v skopeo >/dev/null || { echo '请先安装 skopeo' >&2; exit 1; }
# 使用独立临时目录，避免把构建输出写入用户工作树或复用前次失败留下的层。
tmp=$(mktemp -d /tmp/opensandbox-build.XXXXXXXX)
trap 'rm -rf -- "$tmp"' EXIT
if [[ $1 == --isolated ]]; then
  bash deploy/template-isolated.sh "$context" "$3" "$platform" "$tmp"
  exit 0
fi
# 仅允许操作者显式信任的本地目录。禁用附加证明，保持单平台单清单供导入器校验。
docker buildx build --platform "$platform" --provenance=false --sbom=false \
  --output "type=oci,tar=false,dest=$tmp/layout" "$context"
"$PWD/target/debug/opensandbox" template-import "$tmp/layout" "$3" "$platform"
