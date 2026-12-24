#!/usr/bin/env bash
# 仅由 ack-ha.sh 在本次新建的空命名空间中引入，不能指向常驻控制面。
set -euo pipefail
[[ $ns == opensandbox-ha-"$mark" && $mark =~ ^[a-f0-9]{12}$ &&
   $(kubectl get namespace "$ns" -o jsonpath='{.metadata.uid}') == "$uid" ]]

api_template(){
  k get deploy opensandbox-api -o json | jq -Sc '.spec.template' | sha256sum | cut -d' ' -f1
}
api_probe(){
  forward "$1" a
  identity "http://127.0.0.1:$kport" >"$tmp/probed"
  stop_child "$a_pid";a_pid=''
}
undo_api(){
  k rollout undo deployment/opensandbox-api --to-revision="$1"
  k rollout status deployment/opensandbox-api --timeout=300s
  [[ $(api_template) = "$desired" ]]
  apis >"$tmp/rolled"
  api_probe "$(head -n1 "$tmp/rolled"|cut -f1)"
}
revision_api(){
  k get deploy opensandbox-api -o json | jq -er '.metadata.annotations["deployment.kubernetes.io/revision"]|tonumber'
}
desired=$(api_template)
previous=false
if [[ -n ${OPENSANDBOX_HA_PREVIOUS_RELEASE:-} ]];then
  # 可选的历史制品由操作者提供。复用同一 NAS 中已校验的只读内容，不在集群内构建。
  mapfile -t prior <"$OPENSANDBOX_HA_PREVIOUS_RELEASE"
  [[ ${#prior[@]} = 2 && ${prior[0]} =~ ^[a-f0-9]{64}$ && ${prior[1]} =~ ^[a-f0-9]{64}$ ]]
  ! cmp -s "$OPENSANDBOX_HA_PREVIOUS_RELEASE" .cache/ack/release || { echo '历史版本与现版本一致';exit 1; }
  rev=$(revision_api)
  k get deploy opensandbox-api -o json |jq -e --arg base "${prior[0]}" --arg runner "${prior[1]}" '
    [.spec.template.spec.containers[0].volumeMounts | to_entries[] |
     select((.value.subPath//"")|test("^(base|runner)/[0-9a-f]{64}/")) |
     {op:"replace",path:("/spec/template/spec/containers/0/volumeMounts/"+(.key|tostring)+"/subPath"),
      value:(.value.subPath|split("/")|.[1]=(if .[0]=="base" then $base else $runner end)|join("/"))}]
    |select(length>=2)' >"$tmp/previous.json"
  k patch deployment/opensandbox-api --type=json --patch-file="$tmp/previous.json"
  k rollout status deployment/opensandbox-api --timeout=300s
  [[ $(api_template) != "$desired" ]]
  apis >"$tmp/older"
  api_probe "$(head -n1 "$tmp/older"|cut -f1)"
  undo_api "$rev"
  previous=true
  echo 'PASS 同库 Worker 保持当前版本，API 切换旧版和当前发布制品均有两个就绪副本' |tee -a "$report/summary"
fi

# 只改临时 API 的启动镜像。无效镜像名在本机即被拒绝，无需访问外部镜像仓库。
rev=$(revision_api)
apis >"$tmp/healthy"
k patch deployment/opensandbox-api --type=json -p \
  '[{"op":"replace","path":"/spec/template/spec/containers/0/image","value":"OPENSANDBOX_TEST_INVALID_IMAGE:broken"}]'
deadline=$((SECONDS+150))
while true;do
  k get pods -l app=opensandbox-api -o json >"$tmp/candidates"
  if jq -e 'any(.items[]; .status.containerStatuses[0].state.waiting.reason=="InvalidImageName")' \
      "$tmp/candidates" | grep -qx true;then break;fi
  (( SECONDS < deadline )) || { echo '未观察到候选镜像拒绝';exit 1; }
  sleep 1
done
survivor=$(jq -er '[.items[]|select(.metadata.deletionTimestamp==null and
  any(.status.conditions[]?;.type=="Ready" and .status=="True"))]|select(length==1)|.[0].metadata.name' "$tmp/candidates")
cut -f1 "$tmp/healthy"|grep -Fxq "$survivor"
api_probe "$survivor"
undo_api "$rev"
jq -n --argjson previous "$previous" '{priorReleaseTested:$previous,invalidImage:"InvalidImageName",
  availableDuringFailure:1,readyAfterUndo:2,templateUnchanged:true,readyProbe:true}' >"$report/rollout.json"
echo 'PASS 错误版本未接流量，原副本仍可服务，回退后 Pod 模板摘要一致且双副本就绪'|tee -a "$report/summary"
