#!/usr/bin/env bash
# 只创建一个带随机标记的 Guaranteed Pod，使用生产 patch 路径。此专项需显式选择测试命名空间和镜像。
set -euo pipefail
cd "$(dirname "$0")/.."
: "${KUBECONFIG:?请指定测试集群凭据文件}"
: "${OPENSANDBOX_K8S_NAMESPACE:?请指定测试命名空间}"
: "${OPENSANDBOX_ACK_RESIZE_IMAGE:?请指定含 BusyBox 工具的镜像摘要}"
ns=$OPENSANDBOX_K8S_NAMESPACE
[[ $ns =~ ^[a-z0-9][-a-z0-9]*$ && $OPENSANDBOX_ACK_RESIZE_IMAGE =~ @sha256:[0-9a-f]{64}$ ]]
k() { kubectl --namespace "$ns" --request-timeout=16s "$@"; }

# 先编译再创建，避免构建时间占用 Pod 租期。
bin=$(cargo test --locked --bin opensandbox --no-run --message-format=json-render-diagnostics |
    jq -r 'select(.reason=="compiler-artifact" and .target.name=="opensandbox" and .profile.test) | .executable')
[[ -x $bin ]]
"$bin" --list | grep -Fx 'ack::resize::tests::live: test'
sid=resize-$(openssl rand -hex 8)
pod=opensandbox-$sid
export OPENSANDBOX_RESIZE_TEST_SID=$sid
cleanup() {
    local rc=$? object id
    trap - EXIT
    object=$(k get pod "$pod" --ignore-not-found -o json)
    if [[ -n $object ]]; then
        id=$(jq -er --arg sid "$sid" 'select(.metadata.labels["opensandbox.io/resize-test"]==$sid) | .metadata.uid' <<<"$object")
        [[ -n $id && $id == "${OPENSANDBOX_RESIZE_TEST_UID:-$id}" ]]
        # 以服务端 UID 前置条件删除，防止回收同名替代实例。
        jq -n --arg uid "$id" '{apiVersion:"v1",kind:"DeleteOptions",gracePeriodSeconds:1,preconditions:{uid:$uid}}' |
            k delete --raw "/api/v1/namespaces/$ns/pods/$pod" -f - >/dev/null
        k wait --for=delete "pod/$pod" --timeout=60s --request-timeout=65s
    fi
    object=$(k get pod "$pod" --ignore-not-found -o name)
    [[ -z $object ]]
    echo "已核对测试 Pod 回收"
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
OPENSANDBOX_RESIZE_TEST_UID=$(jq -n --arg name "$pod" --arg sid "$sid" --arg image "$OPENSANDBOX_ACK_RESIZE_IMAGE" '
    {apiVersion:"v1",kind:"Pod",
     metadata:{name:$name,labels:{"opensandbox.io/session":$sid,"opensandbox.io/resize-test":$sid}},
     spec:{automountServiceAccountToken:false,enableServiceLinks:false,restartPolicy:"Never",
       nodeSelector:{"kubernetes.io/arch":"amd64","opensandbox.io/runtime":"gvisor"},
       tolerations:[{key:"opensandbox.io/runtime",operator:"Equal",value:"gvisor",effect:"NoSchedule"}],
       activeDeadlineSeconds:300,terminationGracePeriodSeconds:1,
       containers:[{name:"runtime",image:$image,
         securityContext:{allowPrivilegeEscalation:false,readOnlyRootFilesystem:true,
           runAsNonRoot:true,runAsUser:1000,capabilities:{drop:["ALL"]},seccompProfile:{type:"RuntimeDefault"}},
         command:["sh","-ec","n=0; while :; do n=$((n+1)); echo $n > /tmp/tick.next; mv /tmp/tick.next /tmp/tick; sleep 0.2; done"],
         resizePolicy:[{resourceName:"cpu",restartPolicy:"NotRequired"},{resourceName:"memory",restartPolicy:"NotRequired"}],
         resources:{requests:{cpu:"500m",memory:"512Mi"},limits:{cpu:"500m",memory:"512Mi"}},
         volumeMounts:[{name:"data",mountPath:"/work"},{name:"ticks",mountPath:"/tmp"}]}],
       volumes:[{name:"data",emptyDir:{medium:"Memory",sizeLimit:"400Mi"}},
                {name:"ticks",emptyDir:{medium:"Memory",sizeLimit:"200Mi"}}]}}' |
    k create -f - -o jsonpath='{.metadata.uid}')
export OPENSANDBOX_RESIZE_TEST_UID
[[ -n $OPENSANDBOX_RESIZE_TEST_UID ]]
k wait --for=condition=Ready "pod/$pod" --timeout=180s --request-timeout=190s

container=
started=
tick=0
inspect() {
    local cpu=$1 memory=$2 object now_id reading process birth seq quota period max usage oom
    object=$(k get pod "$pod" -o json)
    jq -e --arg uid "$OPENSANDBOX_RESIZE_TEST_UID" --arg cpu "${cpu}m" --arg memory "${memory}Mi" '
        .metadata.uid==$uid and .status.qosClass=="Guaranteed" and .status.phase=="Running" and
        .status.containerStatuses[0].restartCount==0 and .status.containerStatuses[0].ready and
        ([.spec.containers[0].resources, .status.containerStatuses[0].resources] |
         all(.limits.cpu==$cpu and .limits.memory==$memory and .requests.cpu==$cpu and .requests.memory==$memory))
    ' <<<"$object" >/dev/null
    now_id=$(jq -er '.status.containerStatuses[0].containerID' <<<"$object")
    [[ $now_id == "${container:-$now_id}" ]]
    container=$now_id
    # kubelet 会预先展开 command 里的双美元符号，直接读取 PID 1 的启动时刻排除进程替换。
    reading=$(k exec "$pod" -c runtime -- sh -ec '
        cut -d" " -f1,22 /proc/1/stat
        cat /tmp/tick /sys/fs/cgroup/cpu.max /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory.current
        awk "\$1==\"oom_kill\"{print \$2}" /sys/fs/cgroup/memory.events')
    read -r process birth seq quota period max usage oom <<<"$(tr '\n' ' ' <<<"$reading")"
    [[ $process == 1 && $birth =~ ^[0-9]+$ && $birth == "${started:-$birth}" && $oom == 0 ]]
    (( seq > tick && quota * 1000 == cpu * period && period > 0 && max == memory * 1048576 ))
    started=$birth
    tick=$seq
    printf 'PID=%s 启动时刻=%s 写入=%s cpu.max=%s/%s memory.max=%s 当前用量=%sB 重启=0 OOM=0\n' "$process" "$started" "$tick" "$quota" "$period" "$max" "$usage"
}

change() {
    local start=$SECONDS
    OPENSANDBOX_RESIZE_TEST_CASE=${5:-apply} \
    OPENSANDBOX_RESIZE_TEST_SHAPES="[{\"cpuCount\":$1,\"memoryMB\":$2},{\"cpuCount\":$3,\"memoryMB\":$4}]" \
        "$bin" --ignored --exact ack::resize::tests::live
    printf '专项 %s 耗时约 %s 秒\n' "${5:-apply}" "$((SECONDS-start))"
}
inspect 500 512
change 0.5 512 0.75 512
inspect 750 512
change 0.75 512 0.75 768
inspect 750 768

# 两个内存盘的合计写入超过旧限额，逐字节读回后释放，再收缩。绝不在高水位试探 OOM。
k exec "$pod" -c runtime -- sh -ec '
    dd if=/dev/zero of=/work/sample bs=1048576 count=384 2>/dev/null
    dd if=/dev/zero of=/tmp/sample bs=1048576 count=160 2>/dev/null
    test "$(cat /work/sample /tmp/sample | wc -c)" -eq 570425344
    test "$(cat /sys/fs/cgroup/memory.current)" -gt 536870912'
change 0.75 768 0.5 512 protected
inspect 750 768
k exec "$pod" -c runtime -- sh -ec '
    rm /work/sample /tmp/sample
    test "$(cat /sys/fs/cgroup/memory.current)" -lt 503316480'
echo "PASS 扩容后写入并读回 544 MiB，高水位通过实际用量触发缩容保护，释放后低于旧限额"
change 0.75 768 0.5 512
inspect 500 512
change 0.5 512 0.75 768 rollback
inspect 500 512
echo "PASS 主动演练撤回，重新核对原规格"
echo "PASS 同一 Guaranteed Pod 先上调 CPU，再上调内存，最后一并下调。旧版本请求被拒绝，原进程持续写入"
