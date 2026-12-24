#!/usr/bin/env bash
# 安装阶段使用显式 kubeconfig，后续执行与监控均由本部署的专用 ServiceAccount 访问 ACK。
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
fail(){ echo "$1" >&2; exit 1; }
[[ $EUID == 0 && $(uname -m) == x86_64 ]] || fail 'ACK 快速部署需要 Ubuntu 24.04 x86_64 和 root 权限'
: "${KUBECONFIG:?首次部署请显式指定管理员 kubeconfig 的绝对路径}"
[[ $KUBECONFIG == /* && -f $KUBECONFIG ]] || fail '请选择单个 kubeconfig 文件'
admin=$KUBECONFIG
export RELAY_STATE="$(realpath -m "${RELAY_STATE:-$PWD/.state}")"
[[ ! -e $RELAY_STATE/local ]] || fail '本机执行配置仍在使用，请先迁移或指定独立状态目录'
dir="$RELAY_STATE/ack"
mkdir -p "$dir" .cache/kube
[[ "$(stat -c '%u %a' "$RELAY_STATE")" = '0 700' ]] || fail '状态目录必须属于 root 并设置 0700'
exec 7>"$dir/install.lock"
flock 7
if [[ -f $dir/runtime ]]; then
  # 重跑使用原集群和端口，不能因重新登录而改绑存量会话。
  single_image=${RELAY_K8S_BOOTSTRAP_IMAGE:-}
  . deploy/ack/env.sh
  if [[ ${RELAY_SINGLE_NODE:-0} == 1 && -n $single_image ]]; then export RELAY_K8S_BOOTSTRAP_IMAGE=$single_image; fi
  export KUBECONFIG=$admin
fi
export RELAY_K8S_NAMESPACE=${RELAY_K8S_NAMESPACE:-relay-sandboxes}
ns=$RELAY_K8S_NAMESPACE
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,44}[a-z0-9]$ && $ns != default && $ns != kube-* ]] || fail '请指定业务专用命名空间'
export RELAY_K8S_BOOTSTRAP_IMAGE=${RELAY_K8S_BOOTSTRAP_IMAGE:-registry-ap-northeast-1-vpc.ack.aliyuncs.com/acs/busybox@sha256:f7ca5a32c10d51aeda3b4d01c61c6061f497893d7f6628b92f822f7117182a57}
export RELAY_REGION=${RELAY_REGION:-ap-northeast-1} RELAY_K8S_IMAGE_PVC=relay-images
export RELAY_K8S_CONTROLLER=${RELAY_K8S_CONTROLLER:-$(openssl rand -hex 10)}
export RELAY_KUBECTL="$PWD/.cache/kube/kubectl" PATH="$PWD/.cache/kube:$PATH"
if [[ ! -s $RELAY_KUBECTL ]]; then
  curl -fsSL --max-time 300 --retry 3 https://dl.k8s.io/release/v1.36.8/bin/linux/amd64/kubectl -o "$RELAY_KUBECTL.tmp"
  mv "$RELAY_KUBECTL.tmp" "$RELAY_KUBECTL"
fi
echo "ce77dd448bc306a1dee7b5913fa805b2dd1d6039340b8032b17be1b1c0c79f4d  $RELAY_KUBECTL" | sha256sum --status -c -
chmod 700 "$RELAY_KUBECTL"
kubectl --request-timeout=10s get --raw /readyz |grep -qx ok || fail 'API Server 不可用，请核对 kubeconfig、路由和白名单'
if [[ -f $dir/access ]]; then
  endpoint(){ kubectl --kubeconfig "$1" config view --minify -o jsonpath='{.clusters[0].cluster.server}'; }
  [[ "$(endpoint "$admin")" == "$(endpoint "$dir/access")" ]] || fail '集群入口变化，请先核对原部署'
fi
kubectl get --raw /api/v1 | jq -e 'any(.resources[]; .name=="pods/resize" and (.verbs|index("patch")))' |grep -qx true ||
  fail '集群未开启原地变配'
if [[ -z $(kubectl get namespace "$ns" --ignore-not-found -o name) ]]; then
  kubectl create namespace "$ns"
  kubectl label namespace "$ns" app.kubernetes.io/managed-by=relay
fi
if [[ -n ${RELAY_NAS_SERVER:-} ]]; then
  bash deploy/ack/nas.sh
fi
kubectl -n "$ns" get pvc relay-images -o json | bash deploy/ack/check-volume.sh || fail '请检查 relay-images 绑定状态和访问模式，ACK 需要 RWX'
bash deploy/ack/image-cache.sh apply
bash deploy/ack/controller-access.sh
if [[ ${RELAY_VPA:-0} == 1 ]]; then bash deploy/ack/vpa-install.sh; fi
export KUBECONFIG="$dir/access"
./relay build
bash deploy/ack/package.sh
bash deploy/ack/publish.sh
# 保存参数白名单。凭据只存在 access 文件，管理员配置与签名下载地址不持久化。
for key in RELAY_SINGLE_NODE RELAY_VPA RELAY_K8S_NAMESPACE RELAY_K8S_BOOTSTRAP_IMAGE RELAY_K8S_IMAGE_PVC RELAY_K8S_NODEPOOL RELAY_K8S_CONTROLLER RELAY_REGION \
  RELAY_PORT RELAY_WORKER_PORT RELAY_TLS_PORT RELAY_PG_PORT RELAY_REDIS_PORT RELAY_EXPORTER_PORT \
  RELAY_PROMETHEUS_PORT RELAY_NODE_EXPORTER_PORT RELAY_GRAFANA_PORT RELAY_ALERTMANAGER_PORT RELAY_WITH_MONITOR; do
  [[ -n ${!key:-} ]] || continue
  [[ ${!key} =~ ^[a-zA-Z0-9./_:@-]+$ ]] || fail "$key 配置无效"
  printf '%s=%s\n' "$key" "${!key}"
done >"$dir/runtime.tmp"
mv "$dir/runtime.tmp" "$dir/runtime"
exec 7>&-
if [[ -d $RELAY_STATE/runs/${RELAY_NAMESPACE:-relay}/systemd ]];then
  ./relay systemd restart
  ./relay monitor restart
else
  ./relay restart
fi
./relay status
