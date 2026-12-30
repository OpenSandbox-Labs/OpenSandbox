#!/usr/bin/env bash
# 在已构建 Linux 节点验证真实根目录、镜像变量及 argv。无需外部 Registry。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
name=guest-root-$$
trap 'rm -rf "$tmp"; rm -f ".cache/imports/$name"' EXIT
base=$(cat .cache/image)
cp -a ".cache/oci/$base" "$tmp/layout"
umoci config --image "$tmp/layout:runtime" --config.env GUEST_MARKER=original --config.env PYTHONPATH=/opt/custom --config.workingdir /usr \
  --config.entrypoint /bin/bash --config.cmd=-c --config.cmd='printf "%s" "$GUEST_MARKER:$PWD:$PYTHONPATH" > /home/user/started'
./opensandbox template-import --rootfs "$tmp/layout" "$name"
id=$(cat ".cache/imports/$name")
base_root=$(OPENSANDBOX_DISTRIBUTION_MODE=local target/debug/opensandbox distribution mount public "$base")
root=$(bash tests/template-view.sh public "$id")
test ! -d "$root/opt/imported"
test -f "$root/.opensandbox-channel-v1"
test -x "$root/bin/opensandbox-interpreter"
cmp deploy/opensandbox_memory.py "$root/.opensandbox/helpers/opensandbox_memory.py"
cmp deploy/opensandbox_memory.py "$root/.opensandbox/lib/python3.12/opensandbox_memory.py"
cmp "$base_root/bin/bash" "$root/bin/bash"
jq -e '.Entrypoint == ["/bin/bash"] and (.Env | index("GUEST_MARKER=original") != null)' "$root/.opensandbox/launch.json"
# 仅在私有挂载、PID 与网络命名空间启动本测试自建的可信镜像，不接受外部镜像参数。
mkdir "$tmp/work"
chown 1000:1000 "$tmp/work"
export root tmp
unshare --mount --pid --fork --net --kill-child bash -ec '
mount --bind "$tmp/work" "$root/home/user"
# 模拟运行时设备目录，解释器派生进程会将标准流重定向至 /dev/null。
mount -t tmpfs -o nosuid,noexec,size=1m tmpfs "$root/dev"
touch "$root/dev/null"
mount --bind /dev/null "$root/dev/null"
mount -t proc -o nosuid,noexec,nodev proc "$root/proc"
chroot --userspec=1000:1000 "$root" /bin/opensandbox-guest kernel &
pid=$!
trap "kill $pid 2>/dev/null || true" EXIT
for i in {1..100}; do
  kill -0 "$pid" || exit 1
  if [[ -s $tmp/work/started ]]; then break; fi
  sleep 0.05
done
[[ -s "$tmp/work/started" ]] || { echo "guest 未执行镜像入口，请核对 guest 二进制和基础镜像版本" >&2; exit 1; }
[[ $(cat "$tmp/work/started") == original:/usr:/opt/custom:/.opensandbox/helpers ]]
'
