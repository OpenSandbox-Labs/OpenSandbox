#!/usr/bin/env bash
# 上游组件的独立兼容性测试。使用已安装的控制器，禁止将测试写入现有工作区。
set -euo pipefail
cd "$(dirname "$0")"
: "${KUBECONFIG:?请显式指定测试集群配置}"
export NS="opensandbox-sig-eval-$(openssl rand -hex 5)"
export IMAGE="${IMAGE:-docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028}"
export STORAGE_CLASS="${STORAGE_CLASS:-alicloud-disk-topology-alltype}"
[[ $(kubectl get storageclass "$STORAGE_CLASS" -o jsonpath='{.reclaimPolicy}') == Delete ]]
kubectl -n agent-sandbox-system rollout status deployment/agent-sandbox-controller --timeout=120s
kubectl create namespace "$NS"
cleanup(){
  local pv
  pv=$(kubectl -n "$NS" get pvc work-state-check --ignore-not-found -o jsonpath='{.spec.volumeName}')
  kubectl delete namespace "$NS" --timeout=240s
  if [[ -n $pv ]];then
    kubectl wait --for=delete "pv/$pv" --timeout=180s || [[ -z $(kubectl get "pv/$pv" --ignore-not-found -o name) ]]
  fi
}
trap cleanup EXIT
bash sig-session.sh
bash sig-warm.sh
