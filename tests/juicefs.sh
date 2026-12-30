#!/usr/bin/env bash
# Linux root，依赖 JuiceFS、XFS、FUSE。参数为 cargo test --no-run 生成的 opensandbox 测试二进制。
set -euo pipefail
if [[ ${2:-} != --isolated ]]; then
  export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:-$PWD/.state}/distribution}"
  image=$(<.cache/image)
  OPENSANDBOX_DISTRIBUTION_MODE=local target/debug/opensandbox distribution mount public "$image" >/dev/null
  exec unshare --mount --propagation private bash "$0" "$(realpath "${1:?需要测试二进制}")" --isolated "$image"
fi
umask 077
work=$(mktemp -d)
cd "$work"
cleanup() {
  if mountpoint -q jfs; then umount jfs || return 1; fi
  if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi
  if mountpoint -q state; then umount state || return 1; fi
  rm -rf -- "$work"
}
trap cleanup EXIT
mkdir state jfs objects .cache
printf %s "$3" >.cache/image
truncate -s 512M disk
mkfs.xfs -q -m reflink=1 disk
mount -o loop disk state
export OPENSANDBOX_STATE=$work/state OPENSANDBOX_JUICEFS_ROOT=$work/jfs
export OPENSANDBOX_NAMESPACE=opensandbox_test_juicefs OPENSANDBOX_NODE=node-test
unset JFS_READBACK
meta="sqlite3://$work/meta.db"
juicefs format --storage file --bucket "$work/objects" "$meta" osprobe
for phase in write read; do
  juicefs mount --no-usage-report --no-syslog --metrics 127.0.0.1:0 --cache-dir "$work/cache-$phase" "$meta" "$work/jfs" >"$phase.log" 2>&1 &
  pid=$!
  for _ in {1..150}; do mountpoint -q jfs && break; sleep .1; done
  mountpoint -q jfs || { cat "$phase.log"; exit 1; }
  findmnt -no FSTYPE -T "$work/jfs"
  "$1" --ignored --exact engine_tests::juicefs::juicefs_cow | tee result
  grep -q '1 passed' result
  umount jfs
  wait "$pid"
  unset pid
  export JFS_READBACK=1
done
# 排除普通复制或硬链接，检查共享物理区段和覆盖后的源内容。
test "$(stat -c %i state/source/work.enc)" != "$(stat -c %i state/clone/work.enc)"
filefrag -v state/clone/work.enc | tee extents
grep -q shared extents
cp --reflink=never state/source/work.enc original
printf changed | dd of=state/clone/work.enc conv=notrunc status=none
cmp original state/source/work.enc
echo 'PASS JuiceFS remount, authenticated reflink restore and independent writes'
