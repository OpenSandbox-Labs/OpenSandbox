#!/usr/bin/env bash
# 显式付费专项。只在指定日本测试池内创建一个 Pod 和两个独占 PVC，任何退出路径均按 UID 清理。
set -euo pipefail
umask 077
: "${KUBECONFIG:?请指定测试集群配置文件}"
: "${OPENSANDBOX_K8S_NAMESPACE:?请指定专用测试命名空间}"
: "${OPENSANDBOX_ACK_CSI_IMAGE:?请指定可拉取的 BusyBox 镜像摘要}"
: "${OPENSANDBOX_CSI_RECEIPT_DIR:?请提供本次新建的私有回执目录}"
ns=$OPENSANDBOX_K8S_NAMESPACE
dir=$OPENSANDBOX_CSI_RECEIPT_DIR
[[ $ns == opensandbox-r2 && $OPENSANDBOX_ACK_CSI_IMAGE =~ @sha256:[0-9a-f]{64}$ ]]
mkdir -m 700 "$dir"
sc=alicloud-disk-topology-alltype
driver=diskplugin.csi.alibabacloud.com
nonce=$(openssl rand -hex 8)
pod=opensandbox-csi-$nonce
src=$pod-src
dst=$pod-dst
printf '%s\n' "$nonce" > "$dir/run"
: > "$dir/handles"
declare -A pv uids
phase=preflight
trap 'echo "CSI 专项未完成，阶段 $phase，行 $LINENO" >&2' ERR
k() {
    # 错误可能含资源 ID，只在本机私有目录保留最后一次响应。
    "${OPENSANDBOX_KUBECTL:-kubectl}" --namespace "$ns" --request-timeout=20s "$@" 2>"$dir/last-error"
}
run() { k exec "$pod" -c runtime -- sh -ec "$1"; }
owned() {
    local obj
    obj=$(k get "$1" "$2" --ignore-not-found -o json) || return 1
    [[ -n $obj ]] || return 0
    jq -ce --arg tag "$nonce" --arg uid "${uids[$2]:-}" '
      select(.metadata.labels["opensandbox.io/csi-check"]==$tag and
             ($uid=="" or .metadata.uid==$uid))' <<<"$obj"
}
wait_absent() {
    local until=$((SECONDS+240)) value
    while (( SECONDS < until )); do
        value=$(k get "$1" "$2" -o name --ignore-not-found) && [[ -z $value ]] && return 0
        sleep 2
    done
    return 1
}
remove_owned() {
    local obj id
    obj=$(owned "$1" "$2") || return 1
    [[ -n $obj ]] || return 0
    id=$(jq -er '.metadata.uid' <<<"$obj") || return 1
    jq -n --arg uid "$id" '{apiVersion:"v1",kind:"DeleteOptions",preconditions:{uid:$uid}}' |
        k delete --raw "/api/v1/namespaces/$ns/$1/$2" -f - >/dev/null || return 1
    wait_absent "$1" "$2"
}
record_volume() {
    local claim=$1 obj volume uid handle
    [[ -z ${pv[$claim]:-} ]] || return 0
    obj=$(owned pvc "$claim") || return 1
    [[ -n $obj ]] || return 0
    volume=$(jq -r '.spec.volumeName//""' <<<"$obj") || return 1
    [[ -n $volume ]] || return 0
    uid=$(jq -er '.metadata.uid' <<<"$obj") || return 1
    # 只追踪本次 PVC 动态制备的云盘，绝不直接删除 PV 或通过云 API 删除磁盘。
    handle=$(k get pv "$volume" -o json | jq -er --arg id "$uid" --arg driver "$driver" --arg sc "$sc" '
        select(.spec.claimRef.uid==$id and .spec.storageClassName==$sc and
               .metadata.annotations["pv.kubernetes.io/provisioned-by"]==$driver and
               .spec.persistentVolumeReclaimPolicy=="Delete" and .spec.csi.driver==$driver)
        | .spec.csi.volumeHandle | select(test("^d-[A-Za-z0-9]+$"))') || return 1
    pv[$claim]=$volume
    printf '%s\n' "$handle" >> "$dir/handles"
}
cleanup() {
    local rc=$? failed=0 claim
    trap - EXIT ERR
    for claim in "$src" "$dst"; do record_volume "$claim" || failed=1; done
    remove_owned pods "$pod" || failed=1
    for claim in "$src" "$dst"; do
        remove_owned persistentvolumeclaims "$claim" || failed=1
    done
    for claim in "$src" "$dst"; do
        if [[ -n ${pv[$claim]:-} ]]; then wait_absent pv "${pv[$claim]}" || failed=1; fi
    done
    if (( failed )); then echo '回收未全部确认，请按私有回执核查' >&2; exit 1; fi
    echo "已核对本次 Pod、PVC 和绑定 PV 不存在。云盘释放需独立查询"
    exit "$rc"
}

# WaitForFirstConsumer 配合节点选择器，只允许调度到已存在的专属节点，避免新建其他节点。
k get storageclass "$sc" -o json | jq -e --arg driver "$driver" '
 .provisioner==$driver and .reclaimPolicy=="Delete" and .allowVolumeExpansion and
 .volumeBindingMode=="WaitForFirstConsumer"' >/dev/null
node=$(k get nodes -l opensandbox.io/runtime=gvisor -o json | jq -ce '
  first(.items[] | select(.metadata.labels["topology.kubernetes.io/region"]=="ap-northeast-1" and
       .spec.unschedulable!=true and any(.status.conditions[]; .type=="Ready" and .status=="True")) |
       {name:.metadata.name,hostname:.metadata.labels["kubernetes.io/hostname"]}) | select(.hostname!=null)')
echo "已核对现有专用池、CSI 动态制备、在线扩容与 Delete 回收策略"
trap cleanup EXIT
trap 'exit 130' INT TERM
phase=provision
for claim in "$src" "$dst"; do
    uids[$claim]=$(jq -n --arg name "$claim" --arg tag "$nonce" --arg sc "$sc" '
      {apiVersion:"v1",kind:"PersistentVolumeClaim",metadata:{name:$name,labels:{"opensandbox.io/csi-check":$tag}},
       spec:{storageClassName:$sc,accessModes:["ReadWriteOnce"],volumeMode:"Filesystem",
             resources:{requests:{storage:"20Gi"}}}}' | k create -f - -o jsonpath='{.metadata.uid}')
done
# Pod 卷列表不可在线追加，同一个 Pod 预挂迁移的目标卷。初始写者等待绑定关系验证。
writer='umask 027; n=0
while [ ! -s /tmp/active ];do sleep 0.2;done
while :;do
    if [ -f /tmp/pause ];then
        touch /tmp/stopped
        while [ -f /tmp/pause ];do sleep 0.1;done
        rm /tmp/stopped
    fi
    read -r root </tmp/active
    n=$((n+1))
    echo "$n" >> "$root/events"
    sleep 0.25
done'
uids[$pod]=$(jq -n --arg pod "$pod" --arg tag "$nonce" --argjson node "$node" --arg src "$src" \
    --arg dst "$dst" --arg image "$OPENSANDBOX_ACK_CSI_IMAGE" --arg writer "$writer" '
    {apiVersion:"v1",kind:"Pod",metadata:{name:$pod,labels:{"opensandbox.io/csi-check":$tag}},
     spec:{automountServiceAccountToken:false,enableServiceLinks:false,restartPolicy:"Never",
       activeDeadlineSeconds:900,terminationGracePeriodSeconds:1,
       nodeSelector:{"opensandbox.io/runtime":"gvisor","kubernetes.io/hostname":$node.hostname},
       tolerations:[{key:"opensandbox.io/runtime",operator:"Equal",value:"gvisor",effect:"NoSchedule"}],
       securityContext:{fsGroup:1000,fsGroupChangePolicy:"OnRootMismatch"},
       containers:[{name:"runtime",image:$image,command:["sh","-ec",$writer],
         securityContext:{runAsNonRoot:true,runAsUser:1000,runAsGroup:1000,allowPrivilegeEscalation:false,
                          readOnlyRootFilesystem:true,capabilities:{drop:["ALL"]},seccompProfile:{type:"RuntimeDefault"}},
         resources:{requests:{cpu:"100m",memory:"64Mi"},limits:{cpu:"500m",memory:"256Mi"}},
         volumeMounts:[{name:"src",mountPath:"/src"},{name:"dst",mountPath:"/dst"},{name:"state",mountPath:"/tmp"}]}],
       volumes:[{name:"src",persistentVolumeClaim:{claimName:$src}},
                {name:"dst",persistentVolumeClaim:{claimName:$dst}},{name:"state",emptyDir:{sizeLimit:"16Mi"}}]}}' |
    k create -f - -o jsonpath='{.metadata.uid}')
k wait --for=condition=Ready "pod/$pod" --timeout=200s --request-timeout=210s >/dev/null
record_volume "$src"
record_volume "$dst"
[[ -n ${pv[$src]} && -n ${pv[$dst]} && $(sort -u "$dir/handles" | wc -l) -eq 2 ]]

container=
check_pod() {
    local value
    value=$(owned pod "$pod" | jq -er --argjson node "$node" '
      select(.spec.nodeName==$node.name and .status.phase=="Running" and .status.containerStatuses[0].ready and
             .status.containerStatuses[0].restartCount==0) | .status.containerStatuses[0].containerID')
    [[ -n $value && $value == "${container:-$value}" ]]
    container=$value
}
capacity() {
    local claim=$1 size=$2
    owned pvc "$claim" | jq -e --arg size "$size" --arg pv "${pv[$claim]}" '
      .status.phase=="Bound" and .spec.volumeName==$pv and
      .spec.resources.requests.storage==$size and .status.capacity.storage==$size and
      ([.status.conditions[]? | select(.status=="True" and (.type=="Resizing" or .type=="FileSystemResizePending"))] | length)==0' >/dev/null &&
    k get pv "${pv[$claim]}" -o json | jq -e --arg size "$size" --arg uid "${uids[$claim]}" '
      .spec.claimRef.uid==$uid and .spec.capacity.storage==$size and .status.phase=="Bound"' >/dev/null
}
check_pod
capacity "$src" 20Gi
capacity "$dst" 20Gi
echo "两块独立 20 GiB 盘已绑定，Pod 在选定节点就绪"

phase=online-growth
# 在容器内从自己的挂载点反查设备扇区数；df 的 available 反映工作负载身份可用的空间。
measure() {
    local mount=$1
    run 'mount='"$mount"'
        dev=$(awk -v m="$mount" '"'"'$5==m {print $3; exit}'"'"' /proc/self/mountinfo)
        test -n "$dev"
        if test -r "/sys/dev/block/$dev/size"; then
            sectors=$(cat "/sys/dev/block/$dev/size")
        else
            sectors=$(awk -v dev="$dev" '"'"'($1 ":" $2)==dev {print $3*2; exit}'"'"' /proc/partitions)
        fi
        test -n "$sectors"
        set -- $(df -kP "$mount" | awk "NR==2{print \$2,\$4}")
        echo $((sectors*512)) "$1" "$2"'
}
run 'umask 027
    mkdir -p /src/live/nested
    chmod 750 /src/live
    chmod 700 /src/live/nested
    dd if=/dev/urandom of=/src/live/nested/input bs=1048576 count=8 2>/dev/null
    chmod 640 /src/live/nested/input
    ln -s nested/input /src/live/link
    sha256sum /src/live/nested/input > /tmp/initial.hash
    echo /src/live >/tmp/new
    mv /tmp/new /tmp/active
    sleep 1'
before=$(run 'tail -n 1 /src/live/events')
read -r block fs avail <<<"$(measure /src)"
(( block == 20*1073741824 && avail > 0 && fs > avail && before > 0 ))
printf '源盘扩容前  设备 %s B  文件系统 %s KiB  可用 %s KiB  写入序号 %s\n' "$block" "$fs" "$avail" "$before"
patch=$(jq -cn --arg uid "${uids[$src]}" '[
  {op:"test",path:"/metadata/uid",value:$uid},
  {op:"test",path:"/spec/resources/requests/storage",value:"20Gi"},
  {op:"replace",path:"/spec/resources/requests/storage",value:"24Gi"}]')
start=$SECONDS
k patch pvc "$src" --type=json -p "$patch" -o name >/dev/null
until capacity "$src" 24Gi; do
    (( SECONDS-start < 300 )) || exit 1
    sleep 2
done
check_pod
read -r larger newfs free <<<"$(measure /src)"
(( larger == 24*1073741824 && newfs > fs+3*1048576 && free > avail+3*1048576 ))
run 'sha256sum -c /tmp/initial.hash >/dev/null
    dd if=/dev/urandom of=/src/live/output bs=1048576 count=16 2>/dev/null
    sha256sum /src/live/output >/tmp/output.hash
    sha256sum -c /tmp/output.hash >/dev/null'
after=$(run 'tail -n 1 /src/live/events')
(( after > before ))
printf '源盘扩容后  设备 %s B  文件系统 %s KiB  可用 %s KiB  写入序号 %s  用时约 %s 秒\n' "$larger" "$newfs" "$free" "$after" "$((SECONDS-start))"
echo "PASS 同 Pod UID、同容器、零重启，扩容后原数据完整且新增写入 16 MiB"

# 仅做服务端 dry-run，确认禁止把请求缩到已生效容量以下。
if k patch pvc "$src" --dry-run=server --type=merge -p '{"spec":{"resources":{"requests":{"storage":"20Gi"}}}}' >/dev/null; then
    echo '服务器接受了超出本专项假设的缩容请求，请复核存储策略' >&2
    exit 1
fi
grep -Eiq 'less than|smaller than|decreas|shrink' "$dir/last-error"
capacity "$src" 24Gi
capacity "$dst" 20Gi
read -r smaller dstfs dstfree <<<"$(measure /dst)"
(( smaller == 20*1073741824 && dstfs < newfs && dstfree > 100*1024 ))
printf '目标卷        设备 %s B  文件系统 %s KiB  可用 %s KiB\n' "$smaller" "$dstfs" "$dstfree"
echo "PASS 服务器拒绝原地缩小 PVC，源卷保持 24 GiB，准备迁往独立 20 GiB 目标卷"

phase=migration
# 唯一写者在逐次打开文件前读取路由，确认停写后才复制。旧卷始终保留，回退也复制切换后的新写入。
k exec --request-timeout=120s -i "$pod" -c runtime -- sh -eu <<'GUEST'
pause() {
    touch /tmp/pause
    n=0
    until test -e /tmp/stopped; do n=$((n+1)); test "$n" -lt 60; sleep 0.1; done
}
manifest() {
    (
        cd "$1"
        find . -print | LC_ALL=C sort | while IFS= read -r item; do
            stat -c '%a %u %g %F %n' "$item"
            if test -L "$item"; then readlink "$item"
            elif test -f "$item"; then sha256sum "$item"; fi
        done
    ) > "$2"
}
prepare() {
    test -e /tmp/stopped
    test "$(cat /tmp/active)" = "$1"
    manifest "$1" /tmp/checkpoint
    cp -a "$1" "$2"
}
publish() {
    test -e /tmp/stopped && test "$(cat /tmp/active)" = "$1" || return 1
    manifest "$1" /tmp/source
    manifest "$2" /tmp/candidate
    cmp -s /tmp/checkpoint /tmp/source && cmp -s /tmp/checkpoint /tmp/candidate || return 1
    echo "$2" > /tmp/new
    mv /tmp/new /tmp/active
}
resume() {
    test "$(cat /tmp/active)" = "$1"
    last=$(tail -n 1 "$1/events")
    rm /tmp/pause
    n=0
    until test "$(tail -n 1 "$1/events")" -gt "$last"; do
        n=$((n+1)); test "$n" -lt 60; sleep 0.1
    done
    sleep 0.5
    if test -n "${2:-}"; then test "$(tail -n 1 "$2/events")" -eq "$last"; fi
    awk '$1!=NR {exit 1}' "$1/events"
    tail -n 1 "$1/events"
}
pause
prepare /src/live /dst/bad
echo 'invalid' >>/dst/bad/output
if publish /src/live /dst/bad; then exit 1; fi
old=$(resume /src/live)
echo "PASS 损坏副本校验失败，原卷继续写入至 $old"

pause
prepare /src/live /dst/cut
publish /src/live /dst/cut
if publish /src/live /dst/bad; then exit 1; fi
cut=$(resume /dst/cut /src/live)
test "$cut" -gt "$old"
echo "PASS 校验内容、权限、属主和软链接后切换，旧请求被拒绝，目标卷写入至 $cut"

pause
prepare /dst/cut /src/rollback
publish /dst/cut /src/rollback
back=$(resume /src/rollback /dst/cut)
test "$back" -gt "$cut"
echo "PASS 连同切换后的新写入回退，原卷写入至 $back"

pause
prepare /src/rollback /dst/live
publish /src/rollback /dst/live
final=$(resume /dst/live /src/rollback)
test "$final" -gt "$back"
pause
test "$(readlink /dst/live/link)" = nested/input
cmp -s /src/live/nested/input /dst/live/link
cmp -s /src/live/output /dst/live/output
test "$(stat -c '%a' /dst/live/nested/input)" = 640
awk '$1!=NR {exit 1}' /dst/live/events
echo "PASS 最终在较小目标卷继续，记录连续无重号，共 $(wc -l </dst/live/events) 条"
GUEST
check_pod
capacity "$src" 24Gi
capacity "$dst" 20Gi
echo "PASS 迁移前后仍为同一 Pod 与容器，即将按 UID 回收"
