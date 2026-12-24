#!/usr/bin/env bash
set -euo pipefail
: "${NS:?需要临时命名空间}" "${IMAGE:?需要带 sh 的镜像}"
api=extensions.agents.x-k8s.io/v1beta1
pool=sandboxwarmpools.extensions.agents.x-k8s.io/warm-pool
claim=sandboxclaims.extensions.agents.x-k8s.io/warm-claim
k() { kubectl -n "$NS" "$@"; }

k create -f - <<YAML
apiVersion: $api
kind: SandboxTemplate
metadata:
  name: warm-template
spec:
  podTemplate:
    metadata:
      labels:
        opensandbox-test: warm
    spec:
      automountServiceAccountToken: false
      terminationGracePeriodSeconds: 1
      containers:
        - name: warm
          image: "$IMAGE"
          command: ["sh", "-c", "exec sleep 3600"]
---
apiVersion: $api
kind: SandboxWarmPool
metadata:
  name: warm-pool
spec:
  replicas: 1
  sandboxTemplateRef:
    name: warm-template
YAML

wait_pool() {
  k wait "$pool" --for=jsonpath='{.status.readyReplicas}'=1 --timeout=180s
}
pods() {
  k get pods -l opensandbox-test=warm -o json | jq '[.items[] |
    select(.metadata.deletionTimestamp == null and
      any(.status.conditions[]?; .type == "Ready" and .status == "True")) | .metadata]'
}
wait_pool
original=$(pods | jq -er 'select(length == 1) | .[0].uid')
echo "warm initial UID=$original"
k create -f - <<YAML
apiVersion: $api
kind: SandboxClaim
metadata:
  name: warm-claim
spec:
  warmPoolRef:
    name: warm-pool
YAML
k wait "$claim" --for=condition=Ready --timeout=180s
sandbox=$(k get "$claim" -o json | jq -er '.status.sandbox.name | select(length > 0)')
owner=$(k get "sandboxes.agents.x-k8s.io/$sandbox" -o jsonpath='{.metadata.uid}')

# 领取时池状态可能短暂保留旧值，必须同时看原 Pod 的归属和新 Pod 的 UID。
for ((attempt=0; attempt<90; attempt++)); do
  current=$(pods)
  if replacement=$(jq -er --arg old "$original" --arg owner "$owner" '
    select(length == 2 and any(.[]; .uid == $old and
      any(.ownerReferences[]?; .kind == "Sandbox" and .uid == $owner))) |
    .[] | select(.uid != $old) | .uid' <<<"$current"); then
    wait_pool
    k get --raw "/apis/$api/namespaces/$NS/sandboxwarmpools/warm-pool/scale" |
      jq -e 'select(.kind == "Scale" and .spec.replicas == 1 and .status.replicas == 1) |
        {kind, spec, status}'
    echo "warm sandbox=$sandbox claimed UID=$original replacement UID=$replacement"
    echo 'PASS Claim 领取原 Ready Pod，池中补入不同 UID 的 Ready Pod'
    # 缩池只释放空闲库存，已经交付的会话必须继续运行。
    k scale "$pool" --current-replicas=1 --replicas=0
    # v1.0.14 在计数为零时省略 status.replicas，须同时核对控制器观察到的代次和实存 Pod。
    for ((i=0; i<30; i++)); do
      if k get "$pool" -o json | jq -e '.metadata.generation==.status.observedGeneration and
        .spec.replicas==0 and (.status.replicas//0)==0' >/dev/null &&
        k get pods -l opensandbox-test=warm -o json | jq -e --arg uid "$original" '
        .items | length == 1 and .[0].metadata.uid == $uid and
        .[0].metadata.deletionTimestamp == null and .[0].status.phase=="Running"' >/dev/null; then
        echo 'PASS WarmPool 经 scale 缩至零，已领取 Pod 保持原 UID 和 Running'
        exit 0
      fi
      sleep 2
    done
    echo '缩池后已领取实例或库存不符合预期' >&2
    exit 1
  fi
  sleep 2
done
echo "warm 领取或补池未通过，sandbox=$sandbox original=$original" >&2
jq '[.[] | {name, uid, ownerReferences}]' <<<"$current" >&2
exit 1
