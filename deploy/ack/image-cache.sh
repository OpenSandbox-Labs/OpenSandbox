#!/usr/bin/env bash
# 单独由安装者维护缓存，运行期控制器不需要 DaemonSet 权限。
set -euo pipefail
ns=${OPENSANDBOX_K8S_NAMESPACE:?}
name=opensandbox-image-cache
render(){
  local image=${OPENSANDBOX_K8S_IMAGE:-${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:?}}
  [[ $image =~ ^[^@[:space:]]+@sha256:([0-9a-f]{64})$ ]] || { echo '需要固定 sha256 摘要的镜像' >&2; return 1; }
  jq -n --arg ns "$ns" --arg name "$name" --arg img "$image" --arg hash "${BASH_REMATCH[1]:0:32}" --arg secret "${OPENSANDBOX_K8S_PULL_SECRET:-}" '
    {"app.kubernetes.io/name":$name,"app.kubernetes.io/managed-by":"opensandbox"} as $labels |
    {apiVersion:"apps/v1",kind:"DaemonSet",metadata:{name:$name,namespace:$ns,labels:$labels},
    spec:{selector:{matchLabels:$labels},template:{metadata:{labels:($labels+{"opensandbox.io/cache-digest":$hash})},
      spec:({nodeSelector:{"kubernetes.io/arch":"amd64","opensandbox.io/runtime":"gvisor"},
        tolerations:[{key:"opensandbox.io/runtime",operator:"Equal",value:"gvisor",effect:"NoSchedule"}],
        automountServiceAccountToken:false,enableServiceLinks:false,terminationGracePeriodSeconds:1,
        containers:[{name:"cache",image:$img,imagePullPolicy:"IfNotPresent",command:["/bin/sh","-ec","exec sleep 2147483647"],
          resources:{requests:{cpu:"1m",memory:"2Mi"},limits:{cpu:"50m",memory:"16Mi"}},
          securityContext:{allowPrivilegeEscalation:false,readOnlyRootFilesystem:true,runAsNonRoot:true,runAsUser:65534,
            capabilities:{drop:["ALL"]},seccompProfile:{type:"RuntimeDefault"}}}]}
        +if $secret=="" then {} else {imagePullSecrets:[{name:$secret}]} end)}}}'
}
case ${1:-status} in
  render) render ;;
  status) kubectl -n "$ns" get ds "$name" -o wide ;;
  apply|remove)
    old=$(kubectl -n "$ns" get ds "$name" --ignore-not-found -o json)
    if [[ -n $old ]]; then
      jq -e '.metadata.labels["app.kubernetes.io/managed-by"]=="opensandbox"' <<<"$old" >/dev/null || exit 1
    fi
    if [[ $1 == apply ]]; then render | kubectl -n "$ns" apply -f -
    else kubectl -n "$ns" delete ds "$name" --ignore-not-found; fi ;;
  *) exit 2 ;;
esac
