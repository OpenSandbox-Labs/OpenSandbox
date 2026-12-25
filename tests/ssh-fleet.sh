#!/usr/bin/env bash
# 仅由 accept.sh ssh-fleet 调用。目标机接收运行密钥，验收完成后必须整机销毁。
set -euo pipefail
umask 077
[[ $EUID == 0 && $OPENSANDBOX_NAMESPACE =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
run=$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE
export OPENSANDBOX_REPORT_DIR="$run/ssh-report"
# 即使安装途中失败，也只清理本轮目录中的密钥对应的隧道。
cleanup_tunnels() {
  local dir unit conf
  for dir in "$run"/ssh/ssh-*; do
    [[ -d $dir && ${dir##*/} =~ ^ssh-[a-f0-9]{20}$ ]] || continue
    unit=opensandbox-tunnel-${dir##*/}.service
    conf=/etc/systemd/system/$unit
    [[ -f $conf ]] || continue
    grep -Fq -- " -i $dir/key " "$conf" || grep -Fq -- " -i $dir/key-artifacts " "$conf" || return 1
    systemctl disable --now "$unit"
    rm -- "$conf"
    systemctl daemon-reload
  done
}
trap cleanup_tunnels EXIT
bash deploy/worker-pack.sh --check >/dev/null
node tests/ssh-web.mjs
OPENSANDBOX_SSH_NODE=$(cat "$OPENSANDBOX_REPORT_DIR/ssh-ui-node.txt")
OPENSANDBOX_SSH_TEST_POOL=$(cat "$OPENSANDBOX_REPORT_DIR/ssh-ui-pool.txt")
export OPENSANDBOX_SSH_NODE OPENSANDBOX_SSH_TEST_POOL
OPENSANDBOX_SSH_DUPLICATE=1 node tests/ssh-web.mjs
node tests/ssh-fleet.mjs
node tests/ssh-reconnect.mjs
