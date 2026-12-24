#!/usr/bin/env bash
# 本套私有 Worker 的测试入口，仅改自己刚创建的运行 Pod。读取、等待、资源清理全部转交真实 kubectl。
set -euo pipefail
tool=${OPENSANDBOX_TEST_KUBECTL:?}
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[0-9a-f]{12}$ && ${OPENSANDBOX_EXECUTOR:-} == kubernetes && $tool = /* ]] || exit 2
if [[ ${OPENSANDBOX_TEST_ADMISSION:-} = billing ]];then
  # 只在计量套件临时空间分隔最后一块。字节来自真实 Pod，前后内容不改，模拟两次网络交付。
  dir=$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE
  if [[ ${4:-} = exec && ${10:-} = pod-volume && ${11:-} = send && -f $dir/split-tail ]];then
    [[ $1 = --namespace && $2 = "$OPENSANDBOX_K8S_NAMESPACE" && $5 = opensandbox-rl-* ]] || exit 2
    umask 077
    stream=$(mktemp "$dir/volume.XXXXXXXX")
    trap 'unlink "$stream"' EXIT
    "$tool" "$@" >"$stream"
    # 若上游本身出现短读，原样交还，让运行时按现有策略处理。完整尾块送出后才记录注入成功。
    if ! tail -c 1024 "$stream" | cmp -s -n 1024 - /dev/zero;then cat "$stream";exit 0;fi
    head -c -512 "$stream"
    sleep 0.25
    tail -c 512 "$stream"
    mv "$dir/split-tail" "$dir/split-sent"
    exit 0
  fi
  exec "$tool" "$@"
fi
if [[ ${4:-} != create || ${5:-} != -f || ${6:-} != - ]];then exec "$tool" "$@";fi
[[ $1 = --namespace && $2 = "$OPENSANDBOX_K8S_NAMESPACE" ]] || exit 2
owner=$(printf '%s%s/%s' "${OPENSANDBOX_K8S_CONTROLLER:-}" "$OPENSANDBOX_NAMESPACE" "${OPENSANDBOX_NODE:-node-local}"|sha256sum|cut -c1-24)
# 公平性场景限定在本次 Worker 的同机邻居，调度器负责选择首个节点。不改节点标签和其他租户。
jq -ec --arg scenario "${OPENSANDBOX_TEST_ADMISSION:?}" --arg owner "$owner" --arg label "${OPENSANDBOX_NAMESPACE#opensandbox_test_}" '
  select(.kind=="Pod" and .metadata.labels["opensandbox.io/controller"]==$owner and
    .metadata.labels["app.kubernetes.io/name"]=="opensandbox-sandbox" and .spec.containers[0].name=="runtime")|
  .spec.containers[0].resources.requests.cpu as $cores |
  if $scenario=="ack-fairness" then
    .spec.affinity.podAffinity.requiredDuringSchedulingIgnoredDuringExecution=[{
      labelSelector:{matchLabels:{"opensandbox.io/controller":$owner}},topologyKey:"kubernetes.io/hostname"}]
  elif $cores=="750m" then .spec.containers[0].readinessProbe.initialDelaySeconds=15
  elif $cores=="1250m" then .spec.nodeSelector["opensandbox.io/test-placement"]=$label
  elif $cores=="1500m" then .spec.containers[0].image="OPENSANDBOX_TEST_INVALID_IMAGE:broken"
  else . end' | "$tool" "$@"
