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
export OPENSANDBOX_STATE="$(realpath -m "${OPENSANDBOX_STATE:-$PWD/.state}")"
[[ ! -e $OPENSANDBOX_STATE/local ]] || fail '本机执行配置仍在使用，请先迁移或指定独立状态目录'
dir="$OPENSANDBOX_STATE/ack"
mkdir -p "$dir" .cache/kube
[[ "$(stat -c '%u %a' "$OPENSANDBOX_STATE")" = '0 700' ]] || fail '状态目录必须属于 root 并设置 0700'
exec 7>"$dir/install.lock"
flock 7
if [[ -f $dir/runtime ]]; then
  # 重跑使用原集群和端口，不能因重新登录而改绑存量会话。
  single_image=${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:-}
  . deploy/ack/env.sh
  if [[ ${OPENSANDBOX_SINGLE_NODE:-0} == 1 && -n $single_image ]]; then export OPENSANDBOX_K8S_BOOTSTRAP_IMAGE=$single_image; fi
  export KUBECONFIG=$admin
fi
export OPENSANDBOX_K8S_NAMESPACE=${OPENSANDBOX_K8S_NAMESPACE:-opensandbox-sandboxes}
ns=$OPENSANDBOX_K8S_NAMESPACE
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,44}[a-z0-9]$ && $ns != default && $ns != kube-* ]] || fail '请指定业务专用命名空间'
export OPENSANDBOX_K8S_BOOTSTRAP_IMAGE=${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:-registry-ap-northeast-1-vpc.ack.aliyuncs.com/acs/busybox@sha256:f7ca5a32c10d51aeda3b4d01c61c6061f497893d7f6628b92f822f7117182a57}
export OPENSANDBOX_REGION=${OPENSANDBOX_REGION:-ap-northeast-1} OPENSANDBOX_K8S_IMAGE_PVC=opensandbox-images
export OPENSANDBOX_K8S_CONTROLLER=${OPENSANDBOX_K8S_CONTROLLER:-$(openssl rand -hex 10)}
export OPENSANDBOX_KUBECTL="$PWD/.cache/kube/kubectl" PATH="$PWD/.cache/kube:$PATH"
if [[ ! -s $OPENSANDBOX_KUBECTL ]]; then
  curl -fsSL --max-time 300 --retry 3 https://dl.k8s.io/release/v1.36.8/bin/linux/amd64/kubectl -o "$OPENSANDBOX_KUBECTL.tmp"
  mv "$OPENSANDBOX_KUBECTL.tmp" "$OPENSANDBOX_KUBECTL"
fi
echo "ce77dd448bc306a1dee7b5913fa805b2dd1d6039340b8032b17be1b1c0c79f4d  $OPENSANDBOX_KUBECTL" | sha256sum --status -c -
chmod 700 "$OPENSANDBOX_KUBECTL"
kubectl --request-timeout=10s get --raw /readyz |grep -qx ok || fail 'API Server 不可用，请核对 kubeconfig、路由和白名单'
if [[ -f $dir/access ]]; then
  endpoint(){ kubectl --kubeconfig "$1" config view --minify -o jsonpath='{.clusters[0].cluster.server}'; }
  [[ "$(endpoint "$admin")" == "$(endpoint "$dir/access")" ]] || fail '集群入口变化，请先核对原部署'
fi
kubectl get --raw /api/v1 | jq -e 'any(.resources[]; .name=="pods/resize" and (.verbs|index("patch")))' |grep -qx true ||
  fail '集群未开启原地变配'
if [[ -z $(kubectl get namespace "$ns" --ignore-not-found -o name) ]]; then
  kubectl create namespace "$ns"
  kubectl label namespace "$ns" app.kubernetes.io/managed-by=opensandbox
fi
if [[ -n ${OPENSANDBOX_NAS_SERVER:-} ]]; then
  bash deploy/ack/nas.sh
fi
kubectl -n "$ns" get pvc opensandbox-images -o json | bash deploy/ack/check-volume.sh || fail '请检查 opensandbox-images 绑定状态和访问模式，ACK 需要 RWX'
bash deploy/ack/image-cache.sh apply
bash deploy/ack/controller-access.sh
if [[ ${OPENSANDBOX_VPA:-0} == 1 ]]; then bash deploy/ack/vpa-install.sh; fi
export KUBECONFIG="$dir/access"
./opensandbox build
bash deploy/ack/package.sh
bash deploy/ack/publish.sh
# 保存参数白名单。凭据只存在 access 文件，管理员配置与签名下载地址不持久化。
for key in OPENSANDBOX_SINGLE_NODE OPENSANDBOX_VPA OPENSANDBOX_K8S_NAMESPACE OPENSANDBOX_K8S_BOOTSTRAP_IMAGE OPENSANDBOX_K8S_IMAGE_PVC OPENSANDBOX_K8S_NODEPOOL OPENSANDBOX_K8S_CONTROLLER OPENSANDBOX_REGION \
  OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_TLS_PORT OPENSANDBOX_PG_PORT OPENSANDBOX_REDIS_PORT OPENSANDBOX_EXPORTER_PORT \
  OPENSANDBOX_PROMETHEUS_PORT OPENSANDBOX_NODE_EXPORTER_PORT OPENSANDBOX_GRAFANA_PORT OPENSANDBOX_ALERTMANAGER_PORT OPENSANDBOX_WITH_MONITOR; do
  [[ -n ${!key:-} ]] || continue
  [[ ${!key} =~ ^[a-zA-Z0-9./_:@-]+$ ]] || fail "$key 配置无效"
  printf '%s=%s\n' "$key" "${!key}"
done >"$dir/runtime.tmp"
mv "$dir/runtime.tmp" "$dir/runtime"
exec 7>&-
if [[ -d $OPENSANDBOX_STATE/runs/${OPENSANDBOX_NAMESPACE:-opensandbox}/systemd ]];then
  ./opensandbox systemd restart
  ./opensandbox monitor restart
else
  ./opensandbox restart
fi
./opensandbox status
