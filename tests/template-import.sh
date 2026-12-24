#!/usr/bin/env bash
# 需要已构建的宿主基础镜像。可选传入固定的公开仓库摘要验证联网导入。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
name=import-test-$$
trap 'rm -rf "$tmp"; rm -f ".cache/imports/$name"' EXIT
reject() {
  if ./opensandbox template-import "$1" "$name"; then echo "错误接受 $1" >&2; exit 1; fi
  test ! -e ".cache/imports/$name"
}
reject docker.io/library/alpine:latest
reject docker.io/library/alpine@sha256:deadbeef
mkdir "$tmp/tree"
printf 'imported\n' > "$tmp/tree/sample"
chmod 6755 "$tmp/tree/sample"
umoci init --layout "$tmp/layout"
umoci new --image "$tmp/layout:source"
tar -C "$tmp/tree" -cf - . | umoci raw add-layer --image "$tmp/layout:source" /dev/stdin
./opensandbox template-import "$tmp/layout" "$name"
id=$(cat ".cache/imports/$name")
test -f ".cache/oci/$id/index.json"
file=".cache/images/$id/opt/imported/sample"
cmp "$tmp/tree/sample" "$file"
test ! -u "$file"
test ! -g "$file"
rm ".cache/imports/$name"
manifest=$(jq -r '.manifests[0].digest | split(":")[1]' "$tmp/layout/index.json")
layer=$(jq -r '.layers[0].digest | split(":")[1]' "$tmp/layout/blobs/sha256/$manifest")
printf broken > "$tmp/layout/blobs/sha256/$layer"
reject "$tmp/layout"
if [[ $# -gt 0 ]]; then
  ./opensandbox template-import "$1" "$name"
  test -d ".cache/images/$(cat ".cache/imports/$name")/opt/imported"
fi
