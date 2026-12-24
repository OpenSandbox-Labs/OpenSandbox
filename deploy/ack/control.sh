#!/usr/bin/env bash
# 由部署方预置专用命名空间、数据库、凭据、发布卷和单写工作盘。该入口不复制或打印 Secret 内容。
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
ns=${OPENSANDBOX_K8S_NAMESPACE:?请指定独立的控制器命名空间}
schema=${OPENSANDBOX_NAMESPACE:?请指定独立的数据库 schema}
image=${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:?请提供固定摘要的启动镜像}
replicas=${OPENSANDBOX_API_REPLICAS:-2}
api_secret=${OPENSANDBOX_API_SECRET:-opensandbox-config}
controller=${OPENSANDBOX_K8S_CONTROLLER:-$ns}
[[ $ns =~ ^[a-z0-9][a-z0-9-]{1,44}[a-z0-9]$ && $ns != default && $ns != kube-* ]] || exit 2
[[ $schema =~ ^opensandbox[a-z0-9_]{0,31}$ && $replicas =~ ^([2-9]|[1-9][0-9])$ && $image =~ @sha256:[a-f0-9]{64}$ ]] || exit 2
k(){ kubectl -n "$ns" "$@"; }
cache=.cache/ack
mapfile -t layers <"$cache/release"
control=$(cat "$cache/control.ready")
[[ ${#layers[@]} = 2 && $control =~ ^[a-f0-9]{64}$ ]] || exit 2
for layer in "${layers[@]}"; do [[ $layer =~ ^[a-f0-9]{64}$ ]] || exit 2; done
desktop=false
[[ ! -s .cache/desktop/$(cat .cache/image) ]] || desktop=true
k get pvc opensandbox-images opensandbox-worker-data -o name
k get secret opensandbox-config -o name
if [[ $api_secret != opensandbox-config ]]; then k get secret "$api_secret" -o name; fi
# 发布摘要来自被本仓库校验过的新旧镜像清单。运行中的历史会话仍需按原摘要取回原制品。
for item in "$cache"/releases/*; do
  [[ ${item##*/} =~ ^[0-9a-f]{64}$ && -f $item && ! -L $item && $(wc -l <"$item") = 2 ]] || exit 2
  [[ $(grep -cE '^[a-f0-9]{64}$' "$item") = 2 ]] || exit 2
done
bash deploy/ack/image-cache.sh apply
bash deploy/ack/controller-access.sh --in-cluster
apply(){ k apply --server-side --field-manager=opensandbox-install -f -; }
k create configmap opensandbox-releases --from-file="$cache/releases" --dry-run=client -o json | apply
revision=$(sha256sum "$cache"/releases/* | sha256sum | cut -d' ' -f1)
render_base(){
  jq -n --arg ns "$ns" --arg schema "$schema" --arg region "${OPENSANDBOX_REGION:-ap-northeast-1}" \
    --arg controller "$controller" --arg image "$image" --arg revision "$revision" \
    --arg base "${layers[0]}" --arg runner "${layers[1]}" --arg control "$control" \
    --argjson desktop "$desktop" --argjson replicas "$replicas" --arg apiSecret "$api_secret" \
    -f deploy/ack/control.jq
}
render(){
  if [[ ${OPENSANDBOX_HA:-0} != 1 ]]; then render_base; return; fi
  local endpoint=${OPENSANDBOX_ARTIFACT_ENDPOINT:?请指定外部 S3 端点}
  [[ $endpoint =~ ^https://[a-zA-Z0-9.-]+(:[0-9]+)?/?$ ]] || return 2
  render_base | jq --arg endpoint "$endpoint" --arg bucket "${OPENSANDBOX_ARTIFACT_BUCKET:?}" \
    --argjson canary "${1:-false}" -f deploy/ha/control.jq
}
# 先完成 Worker 的迁移与注册，再启动不具备建表权限的 API。不要等待未配置外部凭证的 API 自行迁移。
render | jq '.items |= map(select(.kind!="Deployment" or .metadata.name!="opensandbox-api"))' | apply
k rollout status deployment/opensandbox-worker --timeout=420s
if [[ ${OPENSANDBOX_HA:-0} == 1 ]]; then
  render true | apply
  k rollout status deployment/opensandbox-canary --timeout=420s
  # 通过独立 Service 连续探测，失败时保留灰度现场，正式 API 不切流。
  for i in {1..5}; do
    k get --raw "/api/v1/namespaces/$ns/services/http:opensandbox-canary:http/proxy/readyz" |
      jq -e '.status=="ready" and .postgres=="up" and .redis=="up" and .workers>0' >/dev/null
    sleep 2
  done
fi
render | jq '.items[]|select(.kind=="Deployment" and .metadata.name=="opensandbox-api")' | apply
if ! k rollout status deployment/opensandbox-api --timeout=420s; then
  if [[ ${OPENSANDBOX_HA:-0} == 1 ]]; then
    k rollout undo deployment/opensandbox-api
    k rollout status deployment/opensandbox-api --timeout=420s
  fi
  exit 1
fi
if [[ ${OPENSANDBOX_HA:-0} == 1 ]]; then
  k delete deployment,service,networkpolicy opensandbox-canary --ignore-not-found
fi
k get pods -l app=opensandbox-api -o json | jq -e --argjson n "$replicas" '
  [.items[]|select(.metadata.deletionTimestamp==null)] |
  length==$n and ([.[].spec.nodeName]|unique|length)==$n and
  all(.[]; .spec.containers[0].securityContext.readOnlyRootFilesystem and
    all(.spec.containers[0].volumeMounts[]; .readOnly==true))'
echo "API 已分布在 $replicas 个不同节点，所有挂载只读"
