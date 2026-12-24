#!/bin/sh
# 启动时只读挂载对应摘要的版本目录，不再为每个沙箱下载和解压完整浏览器镜像。
set -eu
test -f /opt/base/ready
test -f /opt/runner/ready
cp -a /opt/base/lib /opt/base/lib64 /
mkdir -p /usr/bin /opensandbox/.cache
cp -a /opt/base/usr/bin/. /usr/bin/
chmod 0755 / /usr /usr/bin /lib /lib64 /lib/x86_64-linux-gnu /opensandbox /opensandbox/.cache
# runsc 安全挂载要求目标路径无软链接，且需要为 /mnt 下的临时卷创建空目录。
# 上层仅保存挂载点，由该 Pod 独占。原始 NAS 始终只读，客体看到的根仍是只读的。
mkdir -p /opensandbox/layers /opensandbox/.cache/images
/usr/bin/mount -t tmpfs -o size=4m,nosuid,nodev overlaywork /opensandbox/layers
mkdir /opensandbox/layers/upper /opensandbox/layers/work
/usr/bin/mount -t overlay overlay -o lowerdir=/opt/base/opensandbox/.cache/images,upperdir=/opensandbox/layers/upper,workdir=/opensandbox/layers/work /opensandbox/.cache/images
for item in image runsc; do ln -s "/opt/base/opensandbox/.cache/$item" "/opensandbox/.cache/$item"; done
if test -d /opt/base/opensandbox/.cache/desktop; then ln -s /opt/base/opensandbox/.cache/desktop /opensandbox/.cache/desktop; fi
ln -s /opt/runner/opensandbox/opensandbox /opensandbox/opensandbox
test -x /opensandbox/opensandbox
touch /tmp/opensandbox-ready
exec /bin/sh -c 'trap "exit 0" TERM INT; while :; do sleep 3600 & wait $!; done'
