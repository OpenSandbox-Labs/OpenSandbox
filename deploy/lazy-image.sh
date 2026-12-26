#!/usr/bin/env bash
# 发布端使用受信任的 OCI 缓存。共享盘只分发数据，lazy-pins 由运维单独下发到 Worker 的 .cache。
set -euo pipefail
export LC_ALL=C
[[ ( $# == 3 || $# == 4 ) && $2 =~ ^[a-f0-9]{64}$ ]] || { echo 'usage: lazy-image.sh CACHE IMAGE_ID SHARED_DIR [squashfs|erofs]' >&2; exit 2; }
cache=$1 id=$2 shared=$3
case ${4-squashfs} in
  squashfs) file=root.sqfs prefix= ;;
  erofs) file=root.erofs prefix=erofs: ;;
  *) echo 'unsupported filesystem' >&2; exit 2 ;;
esac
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
# runsc 不能在只读根上创建绑定目录。逐级拒绝镜像提供的链接，避免跟随到宿主。
for name in mnt mnt/live; do
  path="$tmp/bundle/rootfs/$name"
  [[ ! -L "$path" ]] || { echo "unsafe mount point: /$name" >&2; exit 1; }
  if [[ ! -d "$path" ]]; then mkdir -m 0755 "$path"; fi
done
if [[ $file == root.erofs ]]; then
  # 直接映射未压缩数据块；固定 UUID 与时间戳，重复发布可复用同一份镜像。
  mkfs.erofs -T 0 -U 00000000-0000-0000-0000-000000000000 "$stage/$file" "$tmp/bundle/rootfs"
else
  mksquashfs "$tmp/bundle/rootfs" "$stage/$file" -mkfs-time 0 -noappend -no-progress -comp gzip
fi
touch "$stage/root.verity"
veritysetup format --no-superblock --salt=- "$stage/$file" "$stage/root.verity" > "$tmp/format"
hash=$(awk '/^Root hash:/ {print $3}' "$tmp/format")
[[ $hash =~ ^[a-f0-9]{64}$ ]]
veritysetup verify --no-superblock --salt=- "$stage/$file" "$stage/root.verity" "$hash"
if ! mv -T "$stage" "$shared/$hash" 2>/dev/null; then
  veritysetup verify --no-superblock --salt=- "$shared/$hash/$file" "$shared/$hash/root.verity" "$hash"
fi
pin=$(mktemp "$cache/lazy-pins/.pin.XXXXXXXX")
echo "$prefix$hash" > "$pin"
mv -T "$pin" "$cache/lazy-pins/$id"
echo "$cache/lazy-pins/$id"
