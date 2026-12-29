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
chmod 600 .state/{pg-user,redis-token,session.key,worker.key}
missing=()
for pkg in libgcc-s1 libssl3t64 ca-certificates curl util-linux mount tar umoci nftables dnsmasq-base; do
  if [[ $(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true) != installed ]]; then missing+=("$pkg"); fi
done
if (( ${#missing[@]} )); then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update
  apt-get install -y --no-install-recommends "${missing[@]}"
fi
kill_mode=mixed
if grep -qx 'OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution' .state/artifacts.env; then
  bash deploy/distribution.sh install
  # NBD 为存活的挂载提供读服务，Worker 重启不能连带杀死 nbdkit。
  kill_mode=process
  if grep -qx 'OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001' .state/artifacts.env; then
    bash deploy/distribution.sh peer
  fi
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
After=network.target
StartLimitIntervalSec=0

[Service]
Type=exec
EnvironmentFile=-/opt/opensandbox-worker/.state/artifacts.env
WorkingDirectory=/opt/opensandbox-worker
Environment=OPENSANDBOX_STATE=/opt/opensandbox-worker/.state TMPDIR=/opt/opensandbox-worker/.cache
Environment=OPENSANDBOX_EXECUTOR=local OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_WORKER_BIND=127.0.0.1
Environment=OPENSANDBOX_NODE=$1 OPENSANDBOX_POOL_ID=$2 OPENSANDBOX_WORKER_PORT=$3
Environment=OPENSANDBOX_PG_PORT=$4 OPENSANDBOX_REDIS_PORT=$5 OPENSANDBOX_NAMESPACE=$6 OPENSANDBOX_REGION=$7
UMask=0077
LimitCORE=0
ExecStart=/opt/opensandbox-worker/target/debug/opensandbox worker --systemd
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
