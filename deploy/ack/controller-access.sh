#!/usr/bin/env bash
# 仅安装时用管理员上下文。集群外控制器使用独立身份，清理它时无需撤销个人管理权限。
set -euo pipefail
umask 077
ns=${OPENSANDBOX_K8S_NAMESPACE:-opensandbox-sandboxes}
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,45}$ ]] || exit 2
name=opensandbox-controller
kubectl apply --server-side --field-manager=opensandbox-install -f - <<EOF
apiVersion: v1
kind: ServiceAccount
metadata: {name: $name, namespace: $ns}
automountServiceAccountToken: false
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: $name, namespace: $ns}
rules:
  - apiGroups: [""]
    resources: [pods]
    verbs: [get, list, watch, create, delete]
  - apiGroups: [""]
    resources: [pods/exec]
    verbs: [get, create]
  - apiGroups: [""]
    resources: [pods/resize]
    verbs: [get, patch]
  - apiGroups: [""]
    resources: [events, persistentvolumeclaims]
    verbs: [get, list]
  - apiGroups: [metrics.k8s.io]
    resources: [pods]
    verbs: [get, list]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata: {name: $name, namespace: $ns}
roleRef: {kind: Role, name: $name, apiGroup: rbac.authorization.k8s.io}
subjects: [{kind: ServiceAccount, name: $name, namespace: $ns}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: $ns-$name}
rules:
  - apiGroups: ["", metrics.k8s.io]
    resources: [nodes]
    verbs: [get, list]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata: {name: $ns-$name}
roleRef: {kind: ClusterRole, name: $ns-$name, apiGroup: rbac.authorization.k8s.io}
subjects: [{kind: ServiceAccount, name: $name, namespace: $ns}]
EOF
# 集群内使用 kubelet 轮换的短期令牌，只复用 RBAC，不生成长期凭据。
if [[ ${1:-} = --in-cluster ]]; then exit 0; fi
dir=${OPENSANDBOX_STATE:-$PWD/.state}/ack
mkdir -p "$dir"
chmod 700 "$dir"
kubectl apply --server-side --field-manager=opensandbox-install -f - <<EOF
apiVersion: v1
kind: Secret
metadata:
  name: $name-access
  namespace: $ns
  annotations:
    kubernetes.io/service-account.name: $name
type: kubernetes.io/service-account-token
EOF
kubectl -n "$ns" wait --for=jsonpath='{.data.token}' "secret/$name-access" --timeout=30s
tmp=$(mktemp "$dir/.install-XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
# 只复制目标服务地址与 CA。凭据走文件描述符，不落命令行、终端和工程源码。
jq -ne --arg ns "$ns" --slurpfile remote <(kubectl config view --minify --flatten --raw -o json | jq '.clusters[0].cluster|{server,"certificate-authority-data"}') \
  --slurpfile identity <(kubectl -n "$ns" get secret "$name-access" -o json | jq '.data.token|@base64d') '
  select(($remote[0].server|startswith("https://")) and ($remote[0]["certificate-authority-data"]|length)>32 and ($identity[0]|length)>32) |
  {apiVersion:"v1",kind:"Config","current-context":"opensandbox",clusters:[{name:"target",cluster:$remote[0]}],
   users:[{name:"controller",user:{token:$identity[0]}}],
   contexts:[{name:"opensandbox",context:{cluster:"target",user:"controller",namespace:$ns}}]}' >"$tmp"
kubectl --kubeconfig "$tmp" -n "$ns" auth can-i create pods --quiet
kubectl --kubeconfig "$tmp" -n "$ns" auth can-i patch pods --subresource=resize --quiet
kubectl --kubeconfig "$tmp" -n "$ns" get pods -o name | wc -l
mv "$tmp" "$dir/access"
echo "控制器访问已配置"
