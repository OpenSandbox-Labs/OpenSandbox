#!/usr/bin/env bash
# ACK 验收专用。执行前核对管理员身份和集群，业务 VPA 必须显式指定 updateMode: InPlace。
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${KUBECONFIG:?请显式指定管理员 kubeconfig 绝对路径}"
[[ $KUBECONFIG == /* && -f $KUBECONFIG ]]
ns=${OPENSANDBOX_K8S_NAMESPACE:-opensandbox-r2}
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,44}[a-z0-9]$ && $ns != default && $ns != kube-* ]] || exit 1
registry=${OPENSANDBOX_VPA_REGISTRY:-registry.k8s.io/autoscaling}
export PATH="$PWD/.cache/kube:$PATH"
k(){ "${OPENSANDBOX_KUBECTL:-kubectl}" -n "$ns" "$@"; }
k config current-context
k get namespace "$ns"
k get --raw /api/v1 | jq -e 'any(.resources[]; .name=="pods/resize" and (.verbs|index("patch")!=null))' >/dev/null
k get --raw "/apis/metrics.k8s.io/v1beta1/namespaces/$ns/pods" >/dev/null

# 原样取自 kubernetes/autoscaler 的 vertical-pod-autoscaler-1.8.1/deploy/vpa-v1-crd-gen.yaml。
# CRD 是集群共享资源，仅补缺，不覆盖托管版本。
for resource in verticalpodautoscalercheckpoints verticalpodautoscalers; do
  name=$resource.autoscaling.k8s.io
  existing=$(k get crd "$name" --ignore-not-found -o name)
  if [[ -z $existing ]]; then
    awk -v name="$name" '/^---$/ {if (found) print doc; doc=""; found=0}
      {doc=doc $0 ORS} $1=="name:" && $2==name {found=1} END {if(found) print doc}' \
      deploy/ack/vpa-1.8.1-crd.yaml | k create -f -
  fi
  k wait --for=condition=Established "crd/$name" --timeout=60s
done
k get crd "$name" -o json | jq -e 'any(.spec.versions[]; .name=="v1" and .served and
  (.schema.openAPIV3Schema.properties.spec.properties.updatePolicy.properties.updateMode.enum|index("InPlace")!=null))' >/dev/null ||
  { echo '已有 VPA CRD 不支持 InPlace，请先协调集群管理员升级' >&2; exit 1; }

# 两个组件都需同步上游内置的目标控制器 informer。仅更新器能改 Pod 注解和资源。
k apply -f - <<'YAML'
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: opensandbox-vpa-workloads}
rules:
- apiGroups: [batch]
  resources: [jobs]
  verbs: [get, list, create, delete, deletecollection]
- apiGroups: [autoscaling.k8s.io]
  resources: [verticalpodautoscalers]
  verbs: [get, list, create, delete, deletecollection]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata: {name: opensandbox-vpa-workloads}
roleRef: {apiGroup: rbac.authorization.k8s.io, kind: Role, name: opensandbox-vpa-workloads}
subjects: [{kind: ServiceAccount, name: opensandbox-controller}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: opensandbox-vpa-reader}
rules:
- apiGroups: [""]
  resources: [pods, limitranges, replicationcontrollers]
  verbs: [get, list, watch]
- apiGroups: [apps]
  resources: [deployments, replicasets, statefulsets, daemonsets]
  verbs: [list, watch]
- apiGroups: [batch]
  resources: [jobs, cronjobs]
  verbs: [list, watch]
- apiGroups: [autoscaling.k8s.io]
  resources: [verticalpodautoscalers]
  verbs: [get, list, watch]
- apiGroups: [""]
  resources: [events]
  verbs: [create, patch]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: opensandbox-vpa-recommender}
rules:
- apiGroups: [""]
  resources: [events]
  verbs: [list, watch]
- apiGroups: [metrics.k8s.io]
  resources: [pods]
  verbs: [list]
- apiGroups: [autoscaling.k8s.io]
  resources: [verticalpodautoscalers/status]
  verbs: [get, patch]
- apiGroups: [autoscaling.k8s.io]
  resources: [verticalpodautoscalercheckpoints]
  verbs: [get, list, watch, create, patch, delete]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: {name: opensandbox-vpa-updater}
rules:
- apiGroups: [""]
  resources: [pods, pods/resize]
  verbs: [patch]
YAML

for component in recommender updater; do
  name=opensandbox-vpa-$component
  k create serviceaccount "$name" --dry-run=client -o yaml | k apply -f -
  for role in opensandbox-vpa-reader "$name"; do
    k create rolebinding "$name-$role" --role="$role" --serviceaccount="$ns:$name" --dry-run=client -o yaml | k apply -f -
  done
  # 短任务验收使用秒级采样和置信窗口，生产应按负载周期重新设置。
  if [[ $component == recommender ]]; then
    port=8942
    args='--recommender-interval=10s, --confidence-interval-cpu=30s, --confidence-interval-memory=30s, --memory-aggregation-interval=1m, --memory-aggregation-interval-count=2, --cpu-histogram-decay-half-life=20s, --memory-histogram-decay-half-life=20s, --pod-recommendation-min-cpu-millicores=10, --pod-recommendation-min-memory-mb=32'
  else
    port=8943
    args='--updater-interval=5s, --min-replicas=1, --use-admission-controller-status=false, --in-recommendation-bounds-eviction-lifetime-threshold=30s'
  fi
  k apply -f - <<YAML
apiVersion: apps/v1
kind: Deployment
metadata: {name: $name}
spec:
  replicas: 1
  strategy: {type: Recreate}
  selector: {matchLabels: {app: $name}}
  template:
    metadata: {labels: {app: $name}}
    spec:
      serviceAccountName: $name
      securityContext:
        runAsNonRoot: true
        runAsUser: 65534
        seccompProfile: {type: RuntimeDefault}
      containers:
      - name: $component
        image: $registry/vpa-$component:1.8.1
        args: [--feature-gates=InPlace=true, --vpa-object-namespace=$ns, $args]
        securityContext:
          allowPrivilegeEscalation: false
          capabilities: {drop: [ALL]}
        resources:
          requests: {cpu: 50m, memory: 128Mi}
          limits: {cpu: 500m, memory: 512Mi}
        readinessProbe:
          httpGet: {path: /health-check, port: $port}
          periodSeconds: 5
YAML
done
for component in recommender updater; do
  k rollout status "deployment/opensandbox-vpa-$component" --timeout=180s
done
