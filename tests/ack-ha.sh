#!/usr/bin/env bash
# 集群管理员专项。始终新建命名空间，只有经 UID 和所有权双重验证的临时资源能被本次测试清理。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
: "${KUBECONFIG:?请在安装后的目录指定管理员 kubeconfig}"
export PATH="$PWD/.cache/kube:$PWD/.cache/tools/bin:$PATH"
src=${OPENSANDBOX_K8S_NAMESPACE:-opensandbox-sandboxes}
[[ -s .cache/ack/control.ready && -s .cache/ack/release && -d tests/node_modules ]] ||
  { echo '请先分发 base、runner、control 三层并安装锁定的测试依赖' >&2;exit 2; }
pv=$(kubectl -n "$src" get pvc opensandbox-images -o jsonpath='{.spec.volumeName}')
export OPENSANDBOX_NAS_SERVER
OPENSANDBOX_NAS_SERVER=$(kubectl get pv "$pv" -o json | jq -er --arg ns "$src" '
  select(.spec.claimRef.namespace==$ns and .spec.claimRef.name=="opensandbox-images" and
    .spec.csi.driver=="nasplugin.csi.alibabacloud.com" and .spec.csi.volumeAttributes.path=="/") |
  .spec.csi.volumeAttributes.server')
class=${OPENSANDBOX_HA_STORAGE_CLASS:-alicloud-disk-topology-alltype}
[[ $class =~ ^[a-z][a-z0-9.-]+$ && $(kubectl get sc "$class" -o jsonpath='{.reclaimPolicy}') = Delete ]] ||
  { echo '专项必须使用会自动回收云盘的存储类' >&2;exit 2; }
mark=$(openssl rand -hex 6)
ns=opensandbox-ha-$mark
tmp=$(mktemp -d "$PWD/.cache/ha.XXXXXXXX")
report=${OPENSANDBOX_REPORT_DIR:-$PWD/.cache/runs}/ha-$(date -u +%Y%m%dT%H%M%SZ)-$mark
mkdir -p -m 700 "$report"
export OPENSANDBOX_HA_SECRETS="$tmp" OPENSANDBOX_HA_MARKER=$mark OPENSANDBOX_NAMESPACE=opensandbox_test_$mark OPENSANDBOX_K8S_NAMESPACE=$ns
export OPENSANDBOX_K8S_CONTROLLER=$mark OPENSANDBOX_API_REPLICAS=2 OPENSANDBOX_API_SECRET=opensandbox-api-config
: "${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:?请提供与发布器一致的固定摘要镜像}"
k(){ kubectl -n "$ns" "$@"; }
uid='' disk='' client='' a_pid='' b_pid=''
stop_child(){
  if [[ -n $1 ]] && kill -0 "$1" 2>&-; then kill "$1" 2>&- || :; wait "$1" || :; fi
}
diagnostics(){
  # 不记录 kubeconfig、环境、Secret、请求体和数据库日志。
  k get pods -o json | jq -c '.items[]|{role:.metadata.labels.app,phase:.status.phase,
    containers:[.status.containerStatuses[]?|{ready,reason:(.state.waiting.reason//.lastState.terminated.reason),restartCount}]}'
  k get events -o json | jq -r '[.items[].reason]|group_by(.)|map({reason:.[0],count:length})'
}
cleanup(){
  ret=$?
  trap - EXIT INT TERM
  set +e
  stop_child "$client";stop_child "$a_pid";stop_child "$b_pid"
  if [[ -s $tmp/proof.json ]];then cp "$tmp/proof.json" "$report/application.json";fi
  if [[ -s $tmp/dependencies.json ]];then cp "$tmp/dependencies.json" "$report/dependencies.json";fi
  rm -rf -- "$tmp"
  if [[ -z $uid ]];then exit "$ret";fi
  if ! kubectl get namespace "$ns" -o json | jq -e --arg id "$uid" --arg mark "$mark" \
    '.metadata.uid==$id and .metadata.labels["opensandbox.io/test"]==$mark' | grep -qx true;then
    echo "命名空间所有权已变化，停止清理 $ns" >&2;exit 1
  fi
  if (( ret ));then diagnostics >"$report/diagnostics.json";cat "$report/diagnostics.json";fi
  disk=$(k get pvc opensandbox-worker-data --ignore-not-found -o jsonpath='{.spec.volumeName}')
  kubectl delete namespace "$ns" --timeout=360s || ret=1
  for suffix in opensandbox-observer opensandbox-controller;do
    binding=$ns-$suffix
    if kubectl get clusterrolebinding "$binding" --ignore-not-found -o json |
      jq -e --arg n "$ns" --arg a "$suffix" '
        .subjects==[{kind:"ServiceAccount",name:$a,namespace:$n}] and .roleRef.name==($n+"-opensandbox-controller")' |grep -qx true; then
      kubectl delete clusterrolebinding "$binding" || ret=1
    fi
  done
  kubectl delete clusterrole "$ns-opensandbox-controller" --ignore-not-found || ret=1
  # Retain 静态 PV 指向发布卷，永远不碰 NAS 内容。工作盘只等 CSI 自行删除，不强摘 finalizer。
  if kubectl get pv "$ns-opensandbox-images" --ignore-not-found -o json | jq -e --arg n "$ns" '
    .spec.claimRef.namespace==$n and .spec.persistentVolumeReclaimPolicy=="Retain" and
    .spec.csi.volumeHandle==($n+"-opensandbox-images")' |grep -qx true;then
    kubectl delete pv "$ns-opensandbox-images" --timeout=90s || ret=1
  fi
  if [[ -n $disk ]];then kubectl wait --for=delete "pv/$disk" --timeout=240s || ret=1;fi
  for item in namespace/$ns clusterrolebinding/$ns-opensandbox-observer clusterrolebinding/$ns-opensandbox-controller \
    clusterrole/$ns-opensandbox-controller pv/$ns-opensandbox-images;do
    remaining=$(kubectl get "$item" --ignore-not-found -o name) || ret=1
    [[ -z $remaining ]] || ret=1
  done
  if (( ret==0 ));then echo "PASS 临时命名空间、跨域授权和专属 PV 回收" |tee -a "$report/summary";fi
  exit "$ret"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
uid=$(kubectl create -f - -o jsonpath='{.metadata.uid}' <<EOF
apiVersion: v1
kind: Namespace
metadata: {name: $ns, labels: {opensandbox.io/test: $mark}}
EOF
)
[[ -n $uid ]]
echo "ACK HA ${report##*/} · ${OPENSANDBOX_TEST_COMMIT:-archive}" |tee "$report/summary"
bash deploy/ack/nas.sh
k create -f - <<EOF
apiVersion: v1
kind: PersistentVolumeClaim
metadata: {name: opensandbox-worker-data, labels: {opensandbox.io/test: $mark}}
spec:
  storageClassName: $class
  accessModes: [ReadWriteOnce]
  resources: {requests: {storage: 20Gi}}
EOF
bash tests/ack-ha-db.sh
bash deploy/ack/control.sh
# 对同一制品和配置重跑，核对服务、存储及进程身份。名称相同但 Pod 被重建也视为有变化。
inventory(){
  k get pod,deployment,service,pvc,configmap,role,rolebinding,serviceaccount,networkpolicy,pdb -o json |
    jq -cr '[.items[]|[.kind,.metadata.name,.metadata.uid]]|sort'
}
inventory >"$tmp/before"
bash deploy/ack/control.sh
inventory >"$tmp/after"
cmp "$tmp/before" "$tmp/after"
kubectl get --raw /version |jq '{kubernetes:.gitVersion}' >"$tmp/version"
kubectl get nodes -l opensandbox.io/runtime=gvisor -o json | jq --slurpfile v "$tmp/version" --arg class "$class" '
  $v[0]+{storageClass:$class,architecture:([.items[].status.nodeInfo.architecture]|unique),
    kubelet:([.items[].status.nodeInfo.kubeletVersion]|unique),
    nodeCount:(.items|length),sameInventoryAfterReinstall:true,computeBackend:"kubernetes",apiReplicas:2}' >"$report/environment.json"
kubectl get csidriver -o json |jq -e '[.items[].metadata.name]|index("nasplugin.csi.alibabacloud.com")!=null' |grep -qx true
k get pvc opensandbox-images opensandbox-worker-data -o json |jq -e 'all(.items[]; .status.phase=="Bound")'|grep -qx true
echo 'PASS 新命名空间重复部署后对象与 Pod UID 不变，RWX 和 RWO 均已绑定' |tee -a "$report/summary"
# API 能看池水位，但不能调度、读 Secret 或修改 Pod。单独核实投射令牌与工作盘边界。
for verb in 'create pods' 'get secrets' 'create pods --subresource=exec';do
  read -ra args <<<"$verb"
  answer=$(k auth can-i "${args[@]}" --as="system:serviceaccount:$ns:opensandbox-observer") || :
  [[ $answer = no ]]
done
k get pods -l app=opensandbox-api -o json | jq -e '
  all(.items[]; .spec.serviceAccountName=="opensandbox-observer" and
    all(.spec.volumes[]; .persistentVolumeClaim==null or
      (.persistentVolumeClaim.claimName=="opensandbox-images" and .persistentVolumeClaim.readOnly)))'
echo 'PASS API 跨节点分布、只读挂载、只读集群权限、数据库无建表权限' | tee -a "$report/summary"
apis(){
  k get pods -l app=opensandbox-api -o json |jq -er '
    [.items[]|select(.metadata.deletionTimestamp==null and any(.status.conditions[]?; .type=="Ready" and .status=="True"))] |
    select(length==2 and (map(.spec.nodeName)|unique|length)==2) |
    sort_by(.metadata.name)[]|[.metadata.name,.metadata.uid,.spec.nodeName]|@tsv'
}
forward(){
  local name=$1 side=$2 port=${3:-} log="$tmp/forward-$2" deadline=$((SECONDS+45)) line
  kport=0
  kubectl -n "$ns" port-forward --address=127.0.0.1 "pod/$name" "$port:18789" >"$log" 2>&1 &
  pid=$!
  if [[ $side = a ]];then a_pid=$pid;else b_pid=$pid;fi
  while (( SECONDS < deadline ));do
    kill -0 "$pid"
    line=$(sed -n -E 's/^Forwarding from 127\.0\.0\.1:([0-9]+) -> 18789.*/\1/p' "$log")
    if [[ $line =~ ^[0-9]+$ ]];then kport=$line;return;fi
    sleep 0.25
  done
  echo '回环转发未就绪' >&2;return 1
}
identity(){
  curl --noproxy '*' -fsS --max-time 12 "$1/readyz" |jq -er '
    select(.workers>0 and .status=="ready" and .postgres=="up" and .redis=="up") |.instance|select(length>0)'
}
. tests/ack-rollout.sh
mapfile -t before < <(apis)
read -r a aid anode <<<"${before[0]}"
read -r b bid bnode <<<"${before[1]}"
forward "$a" a
aport=$kport; export OPENSANDBOX_HA_A=http://127.0.0.1:$aport
forward "$b" b
export OPENSANDBOX_HA_B=http://127.0.0.1:$kport
export OPENSANDBOX_HA_ID_A OPENSANDBOX_HA_ID_B
OPENSANDBOX_HA_ID_A=$(identity "$OPENSANDBOX_HA_A")
OPENSANDBOX_HA_ID_B=$(identity "$OPENSANDBOX_HA_B")
node tests/ack-ha.mjs >"$report/client.log" 2>&1 &
client=$!
deadline=$((SECONDS+420))
while ! grep -qx OPENSANDBOX_HA_REPLACE_A "$report/client.log";do
  if ! kill -0 "$client" 2>&- || (( SECONDS >= deadline ));then
    tail -n 8 "$report/client.log";exit 1
  fi
  sleep 0.5
done
[[ $(k get pod "$a" -o jsonpath='{.metadata.uid}') = "$aid" && $anode != "$bnode" ]]
k delete pod "$a" --wait=false
wait "$a_pid" || :
a_pid=''
deadline=$((SECONDS+200))
replacement=''
while (( SECONDS < deadline ));do
  if current=$(apis);then
    [[ $current = *"$bid"* ]] || { echo '存活副本被替换' >&2;exit 1; }
    replacement=$(awk -v a="$aid" -v b="$bid" '$2!=a && $2!=b {print $1}' <<<"$current")
    [[ -n $replacement ]] && break
  fi
  sleep 1
done
[[ -n $replacement ]]
forward "$replacement" a "$aport"
identity "$OPENSANDBOX_HA_A" >"$tmp/.next"
mv "$tmp/.next" "$tmp/.replaced"
if ! wait "$client";then client='';tail -n 8 "$report/client.log";exit 1;fi
client=''
jq -e '.ok and .released and .readsWhileAUnavailable > 0' "$tmp/proof.json"
grep '^PASS ' "$report/client.log"|tee -a "$report/summary"
[[ $(k get pods -l app.kubernetes.io/name=opensandbox-sandbox -o json|jq '.items|length') = 0 ]]
echo 'PASS API 故障窗口期间 B 实际响应，替换后原 SDK 继续使用，执行 Pod 清零'|tee -a "$report/summary"
if [[ ${OPENSANDBOX_HA_DEPENDENCIES:-1} = 1 ]]; then . tests/ack-dependencies.sh;fi
