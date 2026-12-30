#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
fail() { echo "$*" >&2; exit 1; }
[[ $# == 7 ]] || fail '用法 worker-install.sh NODE POOL PORT PGPORT REDISPORT NAMESPACE REGION'
[[ $7 =~ ^[a-zA-Z0-9._-]{1,64}$ ]] || fail '地域无效'
source /etc/os-release
[[ $EUID == 0 && $ID == ubuntu && $VERSION_ID == 24.04 && $(uname -m) == x86_64 && -d /run/systemd/system ]] ||
  fail '需要 Ubuntu 24.04 x86_64、systemd 和 root'
[[ $(pwd -P) == /opt/opensandbox-worker && $(stat -c %u .) == 0 ]] || fail '请解包到 root 私有目录 /opt/opensandbox-worker'
[[ $1 =~ ^[a-zA-Z0-9_-]{1,80}$ && $2 =~ ^[a-zA-Z0-9_-]{1,80}$ && $6 =~ ^opensandbox[a-z0-9_]{0,31}$ ]] ||
  fail '节点、资源池或命名空间无效'
for port in "$3" "$4" "$5"; do
  [[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || fail '端口无效'
done
for controller in cpu memory pids; do
  grep -qw "$controller" /sys/fs/cgroup/cgroup.controllers || fail "缺少 cgroup v2 控制器 $controller"
done
chmod 700 . .state
chmod 600 .state/{pg-user,redis-token,session.key,worker.key,artifacts.env,distribution.pub}
mode=$(sed -n 's/^OPENSANDBOX_DISTRIBUTION_MODE=//p' .state/artifacts.env)
[[ $mode == local || $mode == lazy ]] || fail '缺少有效的镜像分发模式'
distribution=/var/lib/opensandbox/distribution
grep -Fxq "OPENSANDBOX_DISTRIBUTION_DIR=$distribution" .state/artifacts.env || fail '分发缓存路径无效'
grep -Fxq "OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$PWD/.state/distribution.pub" .state/artifacts.env || fail '缺少分发公钥配置'
if grep -q '^OPENSANDBOX_DISTRIBUTION_SIGNING_KEY=' .state/artifacts.env; then fail '验签节点禁止配置签名私钥'; fi
missing=()
for pkg in libgcc-s1 libssl3t64 ca-certificates curl util-linux mount tar nftables dnsmasq-base; do
  if [[ $(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true) != installed ]]; then missing+=("$pkg"); fi
done
if (( ${#missing[@]} )); then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update
  apt-get install -y --no-install-recommends "${missing[@]}"
fi
OPENSANDBOX_DISTRIBUTION_MODE=$mode bash deploy/distribution.sh install
bash deploy/volumes.sh install
openssl pkey -pubin -in .state/distribution.pub -noout -text_pub | grep -qi '^ED25519' || fail '需要 Ed25519 分发公钥'
install -d -m700 "$distribution"
if ! grep -q '^OPENSANDBOX_ARTIFACT_ENDPOINT=' .state/artifacts.env; then
  # 离线包只合并不可变对象，最后移动清单。已有包可能仍在服务存量挂载。
  [[ $mode == local ]] || fail '按需加载需要制品服务'
  for kind in metadata verity packs manifests; do
    src=scoped/public/$kind
    [[ -d $src ]] || continue
    dst=$distribution/scoped/public/$kind
    install -d -m700 "$dst"
    for file in "$src"/*; do
      [[ -f $file ]] || continue
      if [[ -f $dst/${file##*/} ]]; then rm -- "$file"; else mv -n -- "$file" "$dst/"; fi
    done
  done
fi
if grep -Fxq 'OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001' .state/artifacts.env; then
  bash deploy/distribution.sh peer
fi
# 挂载进程需要跨 Worker 重启存活，避免连带终止 nbdkit 或 JuiceFS。
kill_mode=mixed
if [[ $mode == lazy ]]; then kill_mode=process; fi
if grep -q '^OPENSANDBOX_JUICEFS_ROOT=' .state/artifacts.env; then
  [[ -f .state/juicefs-pg && ! -L .state/juicefs-pg && -s .state/juicefs-pg ]] || fail '缺少共享卷元数据库凭据'
  chmod 600 .state/juicefs-pg
  kill_mode=process
fi
libs=$(ldd target/debug/opensandbox)
[[ $libs != *'not found'* ]] || fail 'Worker 运行库缺失'
.cache/runsc --version
mkdir -p ".state/runs/$6/systemd"
# 隧道由管控机独立维护。只监听本机，重启时即使隧道尚未恢复，也由 systemd 持续重试。
unit=/etc/systemd/system/opensandbox-worker.service
cat > "$unit" <<UNIT
[Unit]
Description=OpenSandbox Worker ($1)
After=network-online.target
RequiresMountsFor=/opt/opensandbox-worker/.state
StartLimitIntervalSec=0

[Service]
Type=exec
EnvironmentFile=/opt/opensandbox-worker/.state/artifacts.env
WorkingDirectory=/opt/opensandbox-worker
Environment=OPENSANDBOX_STATE=/opt/opensandbox-worker/.state TMPDIR=/opt/opensandbox-worker/.cache
Environment=OPENSANDBOX_EXECUTOR=local OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_IMAGE_IMPORT=0 OPENSANDBOX_WORKER_BIND=127.0.0.1
Environment=OPENSANDBOX_NODE=$1 OPENSANDBOX_POOL_ID=$2 OPENSANDBOX_WORKER_PORT=$3
Environment=OPENSANDBOX_PG_PORT=$4 OPENSANDBOX_REDIS_PORT=$5 OPENSANDBOX_NAMESPACE=$6 OPENSANDBOX_REGION=$7
UMask=0077
LimitCORE=0
ExecStart=/bin/bash deploy/volumes.sh worker
Restart=always
RestartSec=3
KillMode=$kill_mode
TimeoutStopSec=600

[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "$unit"
systemctl daemon-reload
systemctl enable opensandbox-worker.service
systemctl restart opensandbox-worker.service
