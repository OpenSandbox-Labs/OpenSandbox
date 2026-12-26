#!/usr/bin/env bash
# Linux 5.6+、root、squashfs-tools，测试只读镜像和内核访问通知。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux && $EUID == 0 ]] || exit 77
cargo test --locked --bin opensandbox engine::prefetch::tests::bounds_and_links
export PREFETCH_TEST_CACHE
PREFETCH_TEST_CACHE=$(mktemp -d)
root="$PREFETCH_TEST_CACHE/images/$(printf 'a%.0s' {1..64})"
trap 'if mountpoint -q "$root"; then umount "$root"; fi; rm -rf -- "$PREFETCH_TEST_CACHE"' EXIT
mkdir -p "$root" "$PREFETCH_TEST_CACHE/src/bin"
printf hello > "$PREFETCH_TEST_CACHE/src/bin/hot"
printf cold > "$PREFETCH_TEST_CACHE/src/bin/cold"
mksquashfs "$PREFETCH_TEST_CACHE/src" "$PREFETCH_TEST_CACHE/image" -quiet -noappend
mount -t squashfs -o ro,nodev,nosuid,loop "$PREFETCH_TEST_CACHE/image" "$root"
OPENSANDBOX_IMAGE_PREFETCH=1 cargo test --locked --bin opensandbox engine::prefetch::tests::readonly_mount -- --ignored
