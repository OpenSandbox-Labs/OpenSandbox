#!/usr/bin/env bash
# 发布端使用受信任的 OCI 缓存。共享盘只分发数据，lazy-pins 由运维单独下发到 Worker 的 .cache。
set -euo pipefail
export LC_ALL=C
[[ $# == 3 && $2 =~ ^[a-f0-9]{64}$ ]] || { echo 'usage: lazy-image.sh CACHE IMAGE_ID SHARED_DIR' >&2; exit 2; }
cache=$1 id=$2 shared=$3
layout="$cache/oci/$id"
[[ $(jq -er '.manifests | select(length == 1) | .[0].digest' "$layout/index.json") == "sha256:$id" ]]
manifest="$layout/blobs/sha256/$id"
[[ $(sha256sum < "$manifest") == "$id  -" ]]
mkdir -p "$shared" "$cache/lazy-pins"
tmp=$(mktemp -d)
stage=$(mktemp -d "$shared/.publish.XXXXXXXX")
trap 'rm -rf -- "$tmp" "$stage"' EXIT
# 从清单重新解包，不把运行节点可能残留的文件打入只读镜像。
umoci unpack --image "$layout:runtime" "$tmp/bundle"
mksquashfs "$tmp/bundle/rootfs" "$stage/root.sqfs" -mkfs-time 0 -noappend -no-progress -comp gzip
touch "$stage/root.verity"
veritysetup format --no-superblock --salt=- "$stage/root.sqfs" "$stage/root.verity" > "$tmp/format"
hash=$(awk '/^Root hash:/ {print $3}' "$tmp/format")
[[ $hash =~ ^[a-f0-9]{64}$ ]]
veritysetup verify --no-superblock --salt=- "$stage/root.sqfs" "$stage/root.verity" "$hash"
if ! mv -T "$stage" "$shared/$hash" 2>/dev/null; then
  veritysetup verify --no-superblock --salt=- "$shared/$hash/root.sqfs" "$shared/$hash/root.verity" "$hash"
fi
pin=$(mktemp "$cache/lazy-pins/.pin.XXXXXXXX")
echo "$hash" > "$pin"
mv -T "$pin" "$cache/lazy-pins/$id"
echo "$cache/lazy-pins/$id"
