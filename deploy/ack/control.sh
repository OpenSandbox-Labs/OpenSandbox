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
render(){
  jq -n --arg ns "$ns" --arg schema "$schema" --arg region "${OPENSANDBOX_REGION:-ap-northeast-1}" \
    --arg controller "$controller" --arg image "$image" --arg revision "$revision" \
    --arg base "${layers[0]}" --arg runner "${layers[1]}" --arg control "$control" \
    --argjson desktop "$desktop" --argjson replicas "$replicas" --arg apiSecret "$api_secret" \
    -f deploy/ack/control.jq
}
# 先完成 Worker 的迁移与注册，再启动不具备建表权限的 API。不要等待未配置外部凭证的 API 自行迁移。
render | jq '.items |= map(select(.kind!="Deployment" or .metadata.name!="opensandbox-api"))' | apply
k rollout status deployment/opensandbox-worker --timeout=420s
render | jq '.items[]|select(.kind=="Deployment" and .metadata.name=="opensandbox-api")' | apply
k rollout status deployment/opensandbox-api --timeout=420s
k get pods -l app=opensandbox-api -o json | jq -e --argjson n "$replicas" '
  [.items[]|select(.metadata.deletionTimestamp==null)] |
  length==$n and ([.[].spec.nodeName]|unique|length)==$n and
  all(.[]; .spec.containers[0].securityContext.readOnlyRootFilesystem and
    all(.spec.containers[0].volumeMounts[]; .readOnly==true))'
echo "API 已分布在 $replicas 个不同节点，所有挂载只读"
