#!/usr/bin/env bash
# 发布器单独挂载可写卷，执行 Pod 只挂载已发布的两个只读目录。
set -euo pipefail
umask 077
ns=${OPENSANDBOX_K8S_NAMESPACE:-opensandbox-sandboxes}
kubectl=${OPENSANDBOX_KUBECTL:-kubectl}
# 大包不走 WebSocket 长流。每次 exec 单独限时，避免断流后一直占着发布器。
export KUBECTL_REMOTE_COMMAND_WEBSOCKETS=false
k(){ "$kubectl" -n "$ns" "$@"; }
upload_chunk() {
  local chunk=$1 package=$2 index=$3 sum attempt
  sum=$(sha256sum "$chunk")
  for attempt in 1 2 3 4; do
    # 先在 Pod 临时盘校验，再写到固定偏移。即使写完后丢失回执，重发也不追加重复字节。
    if timeout -k 5s 60s "$kubectl" -n "$ns" exec -i "$name" -- sh -ec '
      part=$(mktemp /tmp/opensandbox-part.XXXXXXXX)
      trap "rm -f $part $part.err" EXIT
      cat > "$part"
      test "$1" = "$(sha256sum "$part" | cut -d" " -f1)"
      dd if="$part" of="$2" bs=2097152 seek="$3" conv=notrunc 2>"$part.err"
    ' sh "${sum%% *}" "$package" "$index" <"$chunk"; then
      return 0
    fi
    echo "分块 $index 第 $attempt 次传输失败" >&2
    if (( attempt < 4 )); then sleep "$attempt"; fi
  done
  return 1
}
upload_package() {
  local file=$1 package=$2 size i id broken=0
  local -a pending=()
  size=$(stat -c %s "$file")
  # 首块确认凭据、存储与写入路径，余下最多三路并发。各偏移独立，等整批完成再解包。
  for ((i=0; i*2097152<size; i++)); do
    dd if="$file" of="$work/part-$i" bs=2097152 skip="$i" count=1 status=none
    upload_chunk "$work/part-$i" "$package" "$i" &
    pending+=("$!")
    if (( i == 0 || ${#pending[@]} == 3 || (i+1)*2097152 >= size )); then
      for id in "${pending[@]}"; do wait "$id" || broken=1; done
      (( broken == 0 )) || return 1
      pending=()
      rm -f -- "$work"/part-*
    fi
  done
}
install_package() {
  local layer=$1 sha=$2 package=$3
  k exec "$name" -- sh -ec '
    echo "$1  $3" | sha256sum -c - >&2
    parent="/images/$2"
    mkdir -p "$parent"
    stage=$(mktemp -d "$parent/.publish.XXXXXXXX")
    trap "rm -rf $stage" EXIT
    mkdir "$stage/$1"
    tar xzf "$3" -C "$stage/$1"
    chmod 0755 "$stage/$1" "$stage/$1/opensandbox"
    touch "$stage/$1/ready"
    # BusyBox 1.33 无 mv -T。源目录使用最终摘要名，目标指定父目录，
    # 同卷 rename 遇到另一发布器刚提交的非空目录会失败，不会把暂存目录嵌套进去。
    if mv "$stage/$1" "$parent/" 2>"$stage/mv.err"; then
      echo "发布 $2"
    elif test -f "$parent/$1/ready"; then
      echo "复用 $2"
    else
      cat "$stage/mv.err" >&2
      exit 1
    fi
    rm -f "$3"
  ' sh "$sha" "$layer" "$package"
}
publish() {
  local layer=$1 sha=$2 package ready
  ready=$(k exec "$name" -- sh -ec 'if test -f "$1"; then echo ready; fi' sh "/images/$layer/$sha/ready")
  if [[ $ready == ready ]]; then
    echo "复用 $layer"
    return
  fi
  package=$(k exec "$name" -- mktemp /tmp/opensandbox-package.XXXXXXXX)
  if [[ ${OPENSANDBOX_PUBLISH_SOURCE:-stdin} = secret ]]; then
    k exec "$name" -- sh -ec '
      test "$2" = "$(cat /run/release/$1.sha)"
      wget -q -T 90 -O "$3" "$(cat /run/release/$1.url)" 2>/tmp/download.err
    ' sh "$layer" "$sha" "$package"
  else
    upload_package "$cache/$layer.tgz" "$package"
  fi
  install_package "$layer" "$sha" "$package"
}

# 专项测试只借用传输和安装函数，在独立 emptyDir 中运行。
if [[ ${BASH_SOURCE[0]} != "$0" ]]; then return; fi
cd "$(dirname "$0")/../.."
image=${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:?指定带摘要的 BusyBox 镜像}
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,45}$ && $image =~ ^[a-zA-Z0-9./:_-]+@sha256:[a-f0-9]{64}$ ]] || exit 2
name=opensandbox-publish-$(openssl rand -hex 5)
cache=$PWD/.cache/ack
work=$(mktemp -d "$cache/.publish.XXXXXXXX")
trap 'rm -rf -- "$work"; k delete pod "$name" --ignore-not-found --timeout=45s' EXIT
# 可选的私有对象存储只加速大文件上传。不提供时直接走 Kubernetes API。
volumes='[]'
mounts='[]'
if [[ ${OPENSANDBOX_PUBLISH_SOURCE:-stdin} = secret ]]; then
  volumes='[{"name":"release","secret":{"secretName":"opensandbox-runtime-release","defaultMode":256}}]'
  mounts='[{"name":"release","mountPath":"/run/release","readOnly":true}]'
fi
jq -n --arg name "$name" --arg image "$image" --argjson v "$volumes" --argjson m "$mounts" '{
  apiVersion:"v1",kind:"Pod",metadata:{name:$name,labels:{"app.kubernetes.io/managed-by":"opensandbox","app.kubernetes.io/name":"opensandbox-publisher"}},
  spec:{automountServiceAccountToken:false,enableServiceLinks:false,activeDeadlineSeconds:900,
    terminationGracePeriodSeconds:1,restartPolicy:"Never",
    nodeSelector:{"opensandbox.io/runtime":"gvisor"},
    tolerations:[{key:"opensandbox.io/runtime",value:"gvisor",effect:"NoSchedule",operator:"Equal"}],
    volumes:($v+[{name:"images",persistentVolumeClaim:{claimName:"opensandbox-images"}}]),
    containers:[{name:"publish",image:$image,command:["sleep","900"],
      resources:{requests:{cpu:"1",memory:"512Mi"},limits:{cpu:"2",memory:"1Gi"}},
      volumeMounts:($m+[{name:"images",mountPath:"/images"}])}]}}' | k create -f -
k wait --timeout=360s --for=condition=Ready "pod/$name"
layers=(base runner)
if [[ ${1:-} == control ]];then layers=(control); fi
for layer in "${layers[@]}"; do
  read -r sha _ <"$cache/$layer.sha256"
  [[ $sha =~ ^[a-f0-9]{64}$ ]] || exit 2
  publish "$layer" "$sha"
  printf '%s\n' "$sha" >"$work/$layer.ready"
done
if [[ ${1:-} == control ]];then
  mv "$work/control.ready" "$cache/control.ready"
  exit 0
fi
# 各发布进程独立准备两行清单，两层都可读后同卷切换，避免拼出两个版本的组合。
cat "$work"/{base,runner}.ready >"$work/release"
mv "$work"/{base,runner}.ready "$cache/"
# 镜像选择与暂停会话的摘要绑定。域内升级不覆盖其他摘要的分发记录。
if [[ -s $cache/images ]]; then
  mkdir -p "$cache/releases"
  while read -r image; do
    [[ $image =~ ^[a-f0-9]{64}$ ]] || exit 2
    cp "$work/release" "$work/$image"
    mv "$work/$image" "$cache/releases/$image"
  done <"$cache/images"
fi
mv "$work/release" "$cache/release"
