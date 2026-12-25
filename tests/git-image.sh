#!/usr/bin/env bash
# 在解包后的默认镜像内离线检查 HTTPS helper 和动态库，不接触外部仓库或宿主 Git 配置。
set -euo pipefail
cd "$(dirname "$0")/.."
root=".cache/images/$(cat .cache/image)"
test -s "$root/etc/ssl/certs/ca-certificates.crt"
for binary in git git-upload-pack git-receive-pack git-upload-archive; do
  test -x "$root/usr/bin/$binary"
done
# 解包目录不带设备，在独立挂载命名空间临时提供 Git 使用的 /dev/null。
if [[ ${1:-} != --isolated ]]; then exec unshare -m --propagation private bash "$0" --isolated; fi
mount -t tmpfs tmpfs "$root/dev"
touch "$root/dev/null"
mount --bind /dev/null "$root/dev/null"
capabilities=$(printf 'capabilities\n\n' | env -i PATH=/usr/sbin:/usr/bin:/bin HOME=/home/user \
  chroot --userspec=1000:1000 "$root" /usr/lib/git-core/git-remote-https origin https://example.invalid)
grep -qx fetch <<< "$capabilities"
grep -qx push <<< "$capabilities"
echo 'PASS Git 镜像依赖与 HTTPS helper'
