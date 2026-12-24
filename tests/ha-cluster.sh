#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-render} == render ]]; then
  OPENSANDBOX_K8S_NAMESPACE=os-test bash deploy/ha/cluster.sh render |
    jq -e '.spec.numberOfInstances==3 and .spec.patroni.synchronous_mode_strict' >/dev/null
  base=$(jq -n --arg ns os-test --arg schema opensandbox --arg region test \
    --arg controller test --arg image bootstrap --arg revision current \
    --arg base base --arg runner runner --arg control control --argjson desktop false \
    --argjson replicas 3 --arg apiSecret api -f deploy/ack/control.jq)
  overlay(){
    jq --arg endpoint https://s3.example.org --arg bucket opensandbox --argjson canary "$1" \
      -f deploy/ha/control.jq <<<"$base"
  }
  overlay true | jq -e '
    (.items|length)==3 and all(.items[];.metadata.name=="opensandbox-canary") and
    (.items[]|select(.kind=="Deployment")|.spec.replicas==1 and .spec.template.metadata.labels.app=="opensandbox-canary") and
    (.items[]|select(.kind=="Service")|.spec.selector.app=="opensandbox-canary") and
    (.items[]|select(.kind=="NetworkPolicy")|.spec.ingress[0].from[0].podSelector.matchLabels.app=="opensandbox-canary")' >/dev/null
  overlay false | jq -e '
    all(.items[]|select(.kind=="Deployment"); any(.spec.template.spec.containers[0].env[];.value=="https://s3.example.org")) and
    (.items[]|select(.kind=="Service" and .metadata.name=="opensandbox-api")|.spec.selector.app=="opensandbox-api")' >/dev/null
  echo 'PASS 三副本数据库、外部 S3、灰度与正式流量隔离清单'
  exit 0
fi
# 仅允许独立演练环境，逐次删除主 Pod 并等待 Service 指向另一台就绪副本。
ns=${OPENSANDBOX_K8S_NAMESPACE:?}
[[ $1 == failover && $ns =~ ^os-ha-test-[a-z0-9]+$ && ${CONFIRM_FAILOVER:-} == "$ns" ]] || exit 2
k(){ kubectl -n "$ns" "$@"; }
leader(){
  k get endpoints "$1" -o json | jq -er '[.subsets[]?.addresses[]?.targetRef.name]|unique|select(length==1)|.[0]'
}
ready(){
  k get --raw "/api/v1/namespaces/$ns/services/http:opensandbox-api:http/proxy/readyz" |
    jq -e '.status=="ready" and .postgres=="up" and .redis=="up"' >/dev/null
}
ready
for service in os-control opensandbox-redis-master; do
  old=$(leader "$service")
  [[ $old =~ ^(os-control|opensandbox-redis-node)-[0-9]+$ ]]
  k delete pod "$old" --wait=false
  for i in {1..120}; do
    if new=$(leader "$service") && [[ $new != "$old" ]] && ready; then
      echo "PASS $service $old -> $new"
      break
    fi
    [[ $i != 120 ]]; sleep 2
  done
done
