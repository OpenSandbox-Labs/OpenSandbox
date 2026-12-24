#!/usr/bin/env bash
# 只从 ack-ha.sh 引用。所有故障均限定于本次新建并核实所有权的命名空间，停止原实例后只让编排器重启。
[[ ${BASH_SOURCE[0]} != "$0" && $ns = "opensandbox-ha-$mark" && $mark =~ ^[0-9a-f]{12}$ && -n $uid ]] || exit 2
[[ $(kubectl get namespace "$ns" -o jsonpath='{.metadata.uid}') = "$uid" ]]
OPENSANDBOX_HA_ID_A=$(cat "$tmp/.replaced")
# 使用测试 Pod 自己的进程命名空间，让 Worker 不作为 PID 1，从而可以精确定向发 SIGKILL。
# 正常部署不打开此项，且测试 Pod 也不共享宿主机和其他 Pod 的进程。
k patch deployment opensandbox-worker --type=merge -p '{"spec":{"template":{"spec":{"shareProcessNamespace":true}}}}'
k rollout status deployment/opensandbox-worker --timeout=240s
worker_info(){
  k get pods -l app=opensandbox-worker -o json |jq -er '
    [.items[]|select(.metadata.deletionTimestamp==null and .status.containerStatuses[0].ready)]|
    select(length==1)|.[0]|[.metadata.name,.metadata.uid,.status.containerStatuses[0].restartCount]|@tsv'
}
await_new(){
  local end=$((SECONDS+180)) record
  while (( SECONDS<end ));do
    if record=$(worker_info) && [[ $record != "$1" ]]; then return;fi
    sleep 1
  done
  echo '未观察到新的执行进程' >&2;return 1
}
endpoints_ready(){
  local end=$((SECONDS+160))
  while (( SECONDS<end ));do
    if [[ $(identity "$OPENSANDBOX_HA_A" 2>&-) = "$OPENSANDBOX_HA_ID_A" && $(identity "$OPENSANDBOX_HA_B" 2>&-) = "$OPENSANDBOX_HA_ID_B" ]];then return;fi
    sleep 1
  done
  echo '两个管控副本未同时恢复' >&2;return 1
}
await_client(){
  local signal=$1 end=$((SECONDS+300))
  while ! grep -qx "$signal" "$report/dependencies.log";do
    if ! kill -0 "$client" 2>&- || (( SECONDS>=end ));then tail -n 6 "$report/dependencies.log";return 1;fi
    sleep 0.25
  done
}
failed_readiness(){
  local url=$1 status
  # 不能把转发断线当成服务识别到故障。进程必须仍然可用，依赖探针须实际返回 5xx。
  [[ $(curl --noproxy '*' -sS -o "$tmp/live" --max-time 8 -w '%{http_code}' "$url/healthz") = 200 ]]
  status=$(curl --noproxy '*' -sS -o "$tmp/check" --max-time 15 -w '%{http_code}' "$url/readyz")
  [[ $status =~ ^5[0-9]{2}$ ]] || { echo "依赖故障期间 /readyz 返回 $status" >&2;return 1; }
}
cycle_dependency(){
  local db=$1 other=$2 signal=$3 before after start=$SECONDS
  before=$(k get pod opensandbox-db -o json|jq -er --arg c "$db" '.status.containerStatuses[] | select(.name==$c) | .restartCount')
  # 由另一容器持有临时启动闸门，排除“上一进程重启太快而未实际观察到故障”。
  k exec opensandbox-db -c "$other" -- touch "/probe/$db"
  k exec opensandbox-db -c "$db" -- sh -ec 'kill -"$1" 1' sh "$signal"
  while :;do
    after=$(k get pod opensandbox-db -o json|jq -er --arg c "$db" '.status.containerStatuses[] | select(.name==$c) | .restartCount')
    if (( after>before ));then break;fi
    (( SECONDS-start < 24 )) || { echo "$db 未重启" >&2;return 1; }
    sleep 1
  done
  failed_readiness "$OPENSANDBOX_HA_A"
  failed_readiness "$OPENSANDBOX_HA_B"
  k exec opensandbox-db -c "$other" -- rm "/probe/$db"
  k wait pod/opensandbox-db --for=condition=Ready --timeout=80s
  k rollout status deployment/opensandbox-worker --timeout=150s
  endpoints_ready
  if [[ $db = redis ]];then (( SECONDS-start < 60 ));fi
  echo "PASS $db 重启，两个副本存活且就绪探针均报告依赖故障，$((SECONDS-start)) 秒内恢复" |tee -a "$report/summary"
}
endpoints_ready
node tests/ack-dependencies.mjs >"$report/dependencies.log" 2>&1 &
client=$!
await_client OPENSANDBOX_HA_KILL_WORKER
old=$(worker_info)
read -r pod wid restarts <<<"$old"
disk=$(k get pvc opensandbox-worker-data -o jsonpath='{.spec.volumeName}')
[[ -n $disk ]]
k exec "$pod" -c worker -- sh -ec '
  for f in /proc/[0-9]*/exe; do
    if [ "$(readlink "$f")" = /opensandbox/opensandbox ];then
      pid=${f%/exe};pid=${pid##*/}
      test "$pid" -gt 1
      kill -KILL "$pid"
      exit 0
    fi
  done
  exit 1'
await_new "$old"
read -r current current_uid now_restarts < <(worker_info)
[[ $pod = "$current" && $wid = "$current_uid" && $now_restarts -gt $restarts ]]
[[ $(k get pod "$pod" -o jsonpath='{.status.containerStatuses[0].lastState.terminated.exitCode}') = 137 ]]
endpoints_ready
touch "$tmp/.kill-ready"
await_client OPENSANDBOX_HA_REPLACE_WORKER
# 走 Deployment Recreate 策略，等待旧 Worker 完成排空并释放卷后才启动继任者。
k rollout restart deployment/opensandbox-worker
k rollout status deployment/opensandbox-worker --timeout=200s
read -r current current_uid now_restarts < <(worker_info)
[[ $current_uid != "$wid" && $(k get pvc opensandbox-worker-data -o jsonpath='{.spec.volumeName}') = "$disk" ]]
endpoints_ready
touch "$tmp/.worker-ready"
await_client OPENSANDBOX_HA_RESTART_REDIS
cycle_dependency redis postgres TERM
touch "$tmp/.redis-ready"
await_client OPENSANDBOX_HA_RESTART_PG
old=$(worker_info)
cycle_dependency postgres redis INT
await_new "$old"
endpoints_ready
touch "$tmp/.pg-ready"
if ! wait "$client"; then client='';tail -n 7 "$report/dependencies.log";exit 1;fi
client=''
jq -e '.ok' "$tmp/dependencies.json"
grep '^PASS ' "$report/dependencies.log" |tee -a "$report/summary"
[[ $(k get pods -l app.kubernetes.io/name=opensandbox-sandbox -o json|jq '.items|length') = 0 ]]
