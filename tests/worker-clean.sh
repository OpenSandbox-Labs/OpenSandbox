#!/usr/bin/env bash
# 只清理已停机的独占测试目录。共享发布目录不能由测试脚本卸载。
set -euo pipefail
state=${OPENSANDBOX_STATE:?}
dir=${OPENSANDBOX_DISTRIBUTION_DIR:?}
ns=${OPENSANDBOX_NAMESPACE:?}
[[ $ns =~ ^opensandbox_test_[a-f0-9]{12}$ && $OPENSANDBOX_DISTRIBUTION_MODE == local ]] || exit 2
case $OPENSANDBOX_REMOTE_WORKER in
  0) [[ $state =~ /\.cache/regression\.[a-zA-Z0-9]{8}/\.state$ ]] || exit 2 ;;
  1) [[ $state =~ /\.cache/(empty-worker|takeover|auto-takeover)\.[a-zA-Z0-9]{8}/\.state$ ||
        $state =~ /runs/$ns/image-cache-[a-zA-Z0-9]{6}$ || $state == "/root/$ns/.state" ]] || exit 2 ;;
  *) exit 2 ;;
esac
[[ $dir == "$state/distribution" ]] || exit 2
if [[ ! -d $dir ]]; then exit 0; fi
[[ $(realpath "$dir") == "$dir" && ! -L $dir/gc.lock ]] || exit 2
shopt -s nullglob
for lock in "$state"/runs/*/worker/*/node.lock; do flock -n "$lock" true; done
exec 9>>"$dir/gc.lock"
flock -n 9

# 先释放所有模板视图，再逐个拆除它们共用的数据层，不强制卸载仍有引用的挂载。
for root in "$dir"/scoped/*/roots/*; do
  [[ $(realpath "$root") == "$root" ]] || exit 2
  if mountpoint -q "$root"; then
    findmnt -n --mountpoint "$root" -t overlay -O ro >/dev/null
    umount "$root"
  fi
done
for work in "$dir"/scoped/*/devices/*; do
  [[ $(realpath "$work") == "$work" && ! -e $work/nbd && ! -e $work/bitmap ]] || exit 2
  # 与 Device::new 一致，用测试目录绝对路径限定映射名。不能按镜像摘要清理其他 Worker。
  name=osb-v-$(printf '%s' "$work" | sha256sum | cut -d' ' -f1)
  target=${work%/devices/*}/mounts/${work##*/}
  if mountpoint -q "$target"; then
    [[ $(realpath "$target") == "$target" && $(stat -c %d "$target") == $(stat -Lc %r "/dev/mapper/$name") ]] || exit 2
    umount "$target"
  fi
  if [[ -b /dev/mapper/$name ]]; then dmsetup remove --retry "$name"; fi
done
for file in "$dir"/scoped/*/{packs/*.erofs,verity/*.verity}; do
  [[ $(realpath "$file") == "$file" && $(stat -c %h "$file") == 1 ]] || exit 2
  dev=$(losetup -j "$file" -n -O NAME)
  if [[ -n $dev ]]; then
    [[ $dev =~ ^/dev/loop[0-9]+$ ]] || exit 2
    losetup -d "$dev"
  fi
done
