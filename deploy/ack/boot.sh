#!/bin/sh
# ACK 上未配置专用 OCI 仓库时使用。签名下载链接只挂在管理层，禁止写入 Pod 日志或客体环境。
set -eu
umask 077
for layer in base runner; do
    bin=/tmp/opensandbox.tgz
    sha=$(cat "/run/release/$layer.sha")
    if ! wget -q -T 90 -O "$bin" "$(cat "/run/release/$layer.url")" 2>/tmp/release.err; then
        rm -f /tmp/release.err
        echo "release $layer download failed" >&2
        exit 1
    fi
    rm -f /tmp/release.err
    echo "$sha  $bin" | sha256sum -c -
    tar xzf "$bin" -C /
    rm -f "$bin"
done
# 根目录须能由降权后的 Sentry 穿越，实例与运行目录仍由 Rust 以 0700 单独创建。
chmod 0755 / /usr /usr/bin /lib /lib64 /lib/x86_64-linux-gnu /opensandbox /opensandbox/.cache
test -x /opensandbox/opensandbox
touch /tmp/opensandbox-ready
# 退出清理由控制器显式删除 Pod。容器内 PID 1 必须回收 runsc 双重 fork 的孤儿。
exec /bin/sh -c 'trap "exit 0" TERM INT; while :; do sleep 3600 & wait $!; done'
