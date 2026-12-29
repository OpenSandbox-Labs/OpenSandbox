#!/usr/bin/env bash
# 仅在一次性 Linux 下载节点运行。验证 NBD 和服务恢复，禁止给生产服务使用。
set -euo pipefail
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
[[ ${OPENSANDBOX_DISTRIBUTION_TEST:-} == disposable && $EUID == 0 ]]
pack=${1:?public pack digest}
service=${2:?test Worker unit}
[[ $pack =~ ^[0-9a-f]{64}$ && $service =~ ^[a-zA-Z0-9_.@-]+$ ]]
cd "${OPENSANDBOX_DISTRIBUTION_DIR:?}/scoped/public/devices/$pack"
systemctl is-active --quiet "$service"
wait_progress(){
  local before=$1 name=$2
  for _ in {1..60}; do
    if [[ -s cursor && $(<cursor) -gt $before && $(<cursor) -le $size ]];then
      echo "PASS $name $before -> $(<cursor)"
      return
    fi
    sleep 1
  done
  echo "FAIL $name" >&2
  return 1
}
size=$(stat -c %s data)
initial=$(<cursor)
(( initial > 0 && initial + 1024*1024*1024 < size ))
nbd=$(<server.pid)
[[ $nbd =~ ^[0-9]+$ && $(readlink "/proc/$nbd/exe") == /usr/bin/nbdkit ]]
# 只允许终止该内容包对应的只读 NBD 进程，避免误用过期 PID。
grep -Fq -- "$PWD/" "/proc/$nbd/cmdline"
kill -KILL "$nbd"
for _ in {1..50}; do
  if [[ -s server.pid && $(<server.pid) != "$nbd" ]];then break; fi
  sleep 1
done
[[ $(<server.pid) != "$nbd" ]]
wait_progress "$initial" nbd
before=$(<cursor)
old=$(systemctl show -p MainPID --value "$service")
systemctl restart "$service"
[[ $(systemctl show -p MainPID --value "$service") != "$old" ]]
wait_progress "$before" worker
