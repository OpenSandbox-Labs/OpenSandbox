#!/usr/bin/env bash
# Linux root，需 loop、dm-verity、SquashFS、umoci、jq、squashfs-tools、cryptsetup-bin。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $EUID == 0 ]] || exit 77
tmp=$(mktemp -d)
export LAZY_TEST_CACHE="$tmp/worker" OPENSANDBOX_LAZY_DIR="$tmp/share"
mkdir -p "$tmp/cache/oci" "$tmp/data" "$LAZY_TEST_CACHE/images"
trap 'if [[ -n ${root:-} ]] && mountpoint -q "$root"; then umount "$root"; fi; rm -rf -- "$tmp"' EXIT
umoci init --layout "$tmp/layout"
umoci new --image "$tmp/layout:runtime"
dd if=/dev/urandom of="$tmp/data/cold" bs=1M count=32 status=none
echo hello > "$tmp/data/hot"
tar -C "$tmp/data" -cf - . | umoci raw add-layer --image "$tmp/layout:runtime" /dev/stdin
id=$(jq -er '.manifests[0].digest | split(":")[1]' "$tmp/layout/index.json")
export LAZY_TEST_IMAGE="$id"
mv "$tmp/layout" "$tmp/cache/oci/$id"
bash deploy/lazy-image.sh "$tmp/cache" "$id" "$OPENSANDBOX_LAZY_DIR"
cp -r "$tmp/cache/lazy-pins" "$LAZY_TEST_CACHE/"
root="$LAZY_TEST_CACHE/images/$id"
hash=$(cat "$LAZY_TEST_CACHE/lazy-pins/$id")
# 损坏冷文件中间的数据块。启动和读取热文件应成功，首次读取冷文件必须报错。
dd if=/dev/zero of="$OPENSANDBOX_LAZY_DIR/$hash/root.sqfs" bs=4096 seek=4096 count=1 conv=notrunc status=none
cargo test --locked --bin opensandbox lazy::tests::mount_fixture -- --ignored
mountpoint -q "$root"
cmp "$root/hot" "$tmp/data/hot"
[[ -f "$root/cold" && ! -e "$LAZY_TEST_CACHE/oci" ]]
if cat "$root/cold" >/dev/null; then echo '损坏块未被拒绝' >&2; exit 1; fi
echo 'PASS 按需挂载、热文件读取、冷块校验'
