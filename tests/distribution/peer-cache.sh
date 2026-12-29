#!/usr/bin/env bash
# 在测试 Worker 上只读观测分片回收。校验同一份数据，避免其他包的空间变化干扰结论。
set -euo pipefail
[[ $EUID == 0 && ${OPENSANDBOX_DISTRIBUTION_TEST:-} == disposable ]]
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
id=${1:?public EROFS pack digest}
[[ $id =~ ^[0-9a-f]{64}$ ]]
pack=${OPENSANDBOX_DISTRIBUTION_DIR:?}/scoped/public/packs/$id.erofs
volume=$(docker volume inspect opensandbox-dfdaemon --format '{{.Mountpoint}}')
[[ -d $volume/content/tasks ]]
for ((i=0;i<180;i++));do
  if [[ -s "$pack" ]];then break;fi
  sleep 1
done
verify() { [[ $(sha256sum "$1" | cut -d' ' -f1) == "$id" ]]; }
verify "$pack"
bytes=$(stat -c %s "$pack")
# 此用例要求完整下载经过代理，直连路径应另测。未观察到相同的临时数据时不能算通过。
seen=0
while IFS= read -r -d '' f;do
  if verify "$f"; then
    seen=1
    [[ ! "$pack" -ef "$f" ]]
    start=$SECONDS
    while [[ -e "$f" && $((SECONDS-start)) -lt 160 ]];do sleep 2;done
    [[ ! -e "$f" ]]
    printf 'temporary_copy_removed_in_seconds=%s\n' "$((SECONDS-start))"
  fi
done < <(find "$volume/content/tasks" -type f -size "${bytes}c" -print0)
[[ $seen == 1 ]]
verify "$pack"
docker exec opensandbox-dfdaemon /bin/grpc_health_probe -addr=unix:///var/run/dragonfly/dfdaemon.sock
echo "PASS 临时分片回收后本地完整内容包可用 bytes=$bytes"
