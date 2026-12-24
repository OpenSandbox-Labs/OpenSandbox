#!/usr/bin/env bash
# 仅在临时子 cgroup 造负载，不修改宿主或现存实例的限制。
set -euo pipefail
cd "$(dirname "$0")/.."
skip() { echo "SKIP $*" >&2; exit 77; }
[[ $EUID == 0 && -w /sys/fs/cgroup && -e /sys/fs/cgroup/cgroup.controllers ]] || skip '需要可写的 cgroup v2'
[[ $(stat -f -c %T .) != tmpfs ]] || skip '需要磁盘文件系统'
export RECLAIM_TEST_ID="os-reclaim-$$"
cg=/sys/fs/cgroup/$RECLAIM_TEST_ID
tmp=$(mktemp -d .reclaim.XXXXXXXX)
trap 'rm -rf -- "$tmp"; rmdir "$cg"' EXIT
mkdir "$cg"
[[ -w $cg/memory.reclaim && -w $cg/memory.swap.max ]] || skip '需要 memory.reclaim 和 swap 控制器'
echo $((256*1024*1024)) > "$cg/memory.max"
echo 0 > "$cg/memory.swap.max"
(
  echo "$BASHPID" > "$cg/cgroup.procs"
  dd if=/dev/zero of="$tmp/cold" bs=1M count=96 conv=fsync status=none
  exec sleep 300
) &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" || true; rm -rf -- "$tmp"; rmdir "$cg"' EXIT
for i in {1..50}; do
  if awk '$1=="inactive_file"{exit !($2>=67108864)}' "$cg/memory.stat"; then break; fi
  sleep .2
done
before=$(cat "$cg/memory.current")
cargo test --locked --bin opensandbox reclaim::tests::reclaim_fixture -- --ignored --nocapture
after=$(cat "$cg/memory.current")
[[ $after -lt $before && $(cat "$cg/memory.max") == 268435456 ]]
kill -0 "$pid"
grep -qx 'oom 0' "$cg/memory.events"
grep -qx 'oom_kill 0' "$cg/memory.events"
cmp -n $((96*1024*1024)) /dev/zero "$tmp/cold"
echo "PASS before=$before after=$after oom=0 oom_kill=0"
