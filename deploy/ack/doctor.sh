#!/usr/bin/env bash
# 只使用安装后的控制器身份，避免管理员权限掩盖部署问题。
set -euo pipefail
[[ -s $OPENSANDBOX_STATE/ack/runtime && -s $OPENSANDBOX_STATE/ack/access && -x ${OPENSANDBOX_KUBECTL:-} &&
   -n ${OPENSANDBOX_K8S_NAMESPACE:-} && -n ${OPENSANDBOX_K8S_IMAGE_PVC:-} ]] || {
  echo '失败  缺少 ACK 安装配置或控制器凭据'; exit 2
}
k(){ "$OPENSANDBOX_KUBECTL" --kubeconfig "$OPENSANDBOX_STATE/ack/access" --request-timeout=8s -n "$OPENSANDBOX_K8S_NAMESPACE" "$@" 2>/dev/null; }
failed=0
fail(){ echo "失败  $*"; failed=1; }
if k get --raw /version | jq -e '.gitVersion | strings | length>0' >/dev/null 2>&1; then
  echo '通过  Kubernetes API Server 可达'
  # can-i 通过临时授权审查判断权限，不实际创建、执行、删除或读取 Secret。
  rights(){
    local expected=$1 action result bad=0
    shift
    for action in "$@"; do
      read -ra args <<<"$action"
      result=$(k auth can-i "${args[@]}") || :
      # 查询失败不能等同于权限被拒绝。
      if [[ ${result%% *} != "$expected" ]]; then
        fail "RBAC $action 预期 $expected，未获确认"; bad=1
      fi
    done
    if (( !bad )); then echo "通过  RBAC 预期 $expected 的 $# 项权限"; fi
  }
  rights yes 'get pods' 'list pods' 'watch pods' 'create pods' 'delete pods' \
    'get pods --subresource=exec' 'create pods --subresource=exec' \
    'get pods --subresource=resize' 'patch pods --subresource=resize' \
    'get events' 'list events' 'get persistentvolumeclaims' 'list persistentvolumeclaims' \
    'get nodes' 'list nodes' 'get pods.metrics.k8s.io' 'list pods.metrics.k8s.io' \
    'get nodes.metrics.k8s.io' 'list nodes.metrics.k8s.io'
  rights no 'get secrets' 'list secrets' 'create rolebindings' 'patch nodes' 'create clusterrolebindings' 'create pods --all-namespaces'
  selector=opensandbox.io/runtime=gvisor
  if [[ -n ${OPENSANDBOX_K8S_NODEPOOL:-} ]]; then selector+=",alibabacloud.com/nodepool-id=$OPENSANDBOX_K8S_NODEPOOL"; fi
  if counts=$(k get nodes -l "$selector" -o json | jq -er '.items | arrays |
      [length, (map(select(.spec.unschedulable != true and .metadata.deletionTimestamp == null and
      any(.status.conditions[]?; .type=="Ready" and .status=="True")))|length)] | @tsv' 2>/dev/null); then
    read -r total ready <<<"$counts"
    if (( ready )); then echo "通过  执行池 Ready 且未封锁 $ready/$total"
    elif (( total )); then fail "执行池无可用节点 0/$total"
    else echo '待核  执行池匹配 0 台，可能已缩零，需核对标签和扩容策略'; fi
  else fail '执行池查询失败'; fi
  k get pvc "$OPENSANDBOX_K8S_IMAGE_PVC" -o json | bash deploy/ack/check-volume.sh || fail '制品卷绑定或访问模式异常'
else fail 'API Server 不可达或拒绝访问，跳过 RBAC、执行池和制品卷'; fi
if curl -q --noproxy '*' -fs --max-time 10 "http://127.0.0.1:${OPENSANDBOX_PORT:-18789}/readyz" |
  jq -e '.status=="ready" and .postgres=="up" and .redis=="up" and (.workers|numbers)>0' >/dev/null 2>&1; then
  echo '通过  控制服务 · PostgreSQL · Redis · Worker 心跳'
else fail '控制服务 /readyz 或依赖异常'; fi
exit "$failed"
