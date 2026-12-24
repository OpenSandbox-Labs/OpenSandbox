#!/usr/bin/env bash
# 真正的 kube-apiserver + 临时 etcd。没有 kubelet，不接触本机任何 kubeconfig 或已有集群。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
[[ "$(uname -m)" = x86_64 ]] || { echo "可选控制面验收使用 amd64 二进制";exit 1; }
export OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)" OPENSANDBOX_PORT=19887 OPENSANDBOX_WORKER_PORT=19890 OPENSANDBOX_TLS_PORT=0
export OPENSANDBOX_CLUSTER_ENDPOINTS=https://127.0.0.1:19643
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
project=$PWD
opensandbox="$project/target/debug/opensandbox"
cache="$PWD/.cache/kube"
mkdir -p "$cache"
work=$(mktemp -d "$cache/suite.XXXXXX")
exec 8>"$cache/lock"
flock 8
cleanup(){
  local ret=$?
  trap - EXIT
  if [[ -n "${started:-}" ]];then "$opensandbox" api-down; "$opensandbox" worker-down; "$opensandbox" clean-test; fi
  if [[ -n "${apipid:-}" ]];then kill "$apipid" 2>/dev/null || true;wait "$apipid" || true;fi
  if [[ -n "${etcdpid:-}" ]];then kill "$etcdpid" 2>/dev/null || true;wait "$etcdpid" || true;fi
  if [[ "$ret" != 0 ]];then tail -n 4 "$work/etcd.log" "$work/apiserver.log" 2>/dev/null |cut -c1-230 || true;fi
  rm -rf -- "$work"
  exit "$ret"
}
trap cleanup EXIT
if ss -ltn | grep -Eq ':(19643|19237|19238|19887|19890) ';then echo "验收端口已被占用";exit 1;fi
for name in kube-apiserver kubectl;do
  if [[ ! -s "$cache/$name" ]];then curl -fsSL --max-time 300 --retry 3 "https://dl.k8s.io/release/v1.36.8/bin/linux/amd64/$name" -o "$cache/$name";fi
  hash=d2a2d144a856a4cba0fdd1e590f22428103699df538c6dd56c9054c4369e95ee
  if [[ "$name" = kubectl ]];then hash=ce77dd448bc306a1dee7b5913fa805b2dd1d6039340b8032b17be1b1c0c79f4d;fi
  printf '%s  %s\n' "$hash" "$cache/$name"|sha256sum --status -c -
  chmod 700 "$cache/$name"
done
if [[ ! -s "$cache/etcd.tar.gz" ]];then curl -fsSL --max-time 300 --retry 3 https://github.com/etcd-io/etcd/releases/download/v3.7.4/etcd-v3.7.4-linux-amd64.tar.gz -o "$cache/etcd.tar.gz";fi
echo "a0d47d07d081c12611fe69dc81a16ae8dd758401c0fe3a83d508823a1dac558e  $cache/etcd.tar.gz" |sha256sum --status -c -
tar xfz "$cache/etcd.tar.gz" --no-same-owner -C "$cache" --strip-components=1 etcd-v3.7.4-linux-amd64/etcd
openssl req -new -x509 -newkey rsa:2048 -nodes -subj /CN=opensandbox-k8s -addext basicConstraints=critical,CA:true -days 1 \
  -keyout "$work/ca-key" -out "$work/ca" 2>"$work/openssl.log"
# 叶证书须与 CA 分开。etcd 双向认证，其他本机进程不应读到临时控制面的数据。
openssl req -new -newkey rsa:2048 -nodes -subj /CN=localhost -keyout "$work/key" -out "$work/csr" 2>>"$work/openssl.log"
printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:false\nextendedKeyUsage=serverAuth,clientAuth\n' > "$work/ext"
openssl x509 -req -days 1 -in "$work/csr" -CA "$work/ca" -CAkey "$work/ca-key" -CAcreateserial -out "$work/server" -extfile "$work/ext" 2>>"$work/openssl.log"
openssl genrsa -out "$work/sa" 2048 2>>"$work/openssl.log"
openssl rsa -in "$work/sa" -pubout -out "$work/sa.pub" 2>>"$work/openssl.log"
admin="$(openssl rand -hex 32)"
reader="$(openssl rand -hex 32)"
printf '%s,bootstrap,1,"system:masters"\n%s,opensandbox-reader,2,"opensandbox-test"\n' "$admin" "$reader" >"$work/tokens"
export KUBECONFIG="$work/config"
cat > "$KUBECONFIG" <<EOF
apiVersion: v1
kind: Config
clusters:
- name: local
  cluster:
    certificate-authority: $work/ca
    server: $OPENSANDBOX_CLUSTER_ENDPOINTS
contexts:
- name: local
  context:
    cluster: local
    user: admin
current-context: local
users:
- name: admin
  user:
    token: "$admin"
EOF
unset admin reader
export GOMAXPROCS=2 GOMEMLIMIT=256MiB
"$cache/etcd" --data-dir="$work/data" --cert-file="$work/server" --key-file="$work/key" --trusted-ca-file="$work/ca" --client-cert-auth \
  --peer-cert-file="$work/server" --peer-key-file="$work/key" --peer-trusted-ca-file="$work/ca" --peer-client-cert-auth \
  --listen-client-urls=https://127.0.0.1:19237 --advertise-client-urls=https://127.0.0.1:19237 \
  --listen-peer-urls=https://127.0.0.1:19238 --initial-advertise-peer-urls=https://127.0.0.1:19238 \
  --initial-cluster=default=https://127.0.0.1:19238 --log-level=warn >"$work/etcd.log" 2>&1 8>&- &
etcdpid=$!
"$cache/kube-apiserver" --etcd-servers=https://127.0.0.1:19237 --bind-address=127.0.0.1 --advertise-address=127.0.0.1 \
  --secure-port=19643 --etcd-cafile="$work/ca" --etcd-certfile="$work/server" --etcd-keyfile="$work/key" \
  --tls-cert-file="$work/server" --tls-private-key-file="$work/key" --token-auth-file="$work/tokens" \
  --anonymous-auth=false --authorization-mode=RBAC --service-cluster-ip-range=10.252.0.0/16 \
  --service-account-signing-key-file="$work/sa" --service-account-key-file="$work/sa.pub" --service-account-issuer=https://opensandbox.invalid \
  --cert-dir="$work/certs" >"$work/apiserver.log" 2>&1 8>&- &
apipid=$!
kube() { "$cache/kubectl" --kubeconfig="$KUBECONFIG" --cache-dir="$work/client" --request-timeout=6s "$@"; }
for _ in {1..90};do
  if kube get --raw /readyz >"$work/probe" 2>&1;then break;fi
  if ! kill -0 "$apipid" 2>/dev/null;then exit 1;fi
  sleep .5
done
kube get --raw /readyz
echo
kube create clusterrole opensandbox-discovery --verb=list --resource=nodes
kube create clusterrolebinding opensandbox-discovery --clusterrole=opensandbox-discovery --user=opensandbox-reader
kube create role opensandbox-pods --verb=list --resource=pods -n default
kube create rolebinding opensandbox-pods --role=opensandbox-pods --user=opensandbox-reader -n default
started=1
"$opensandbox" worker-up 8>&-
"$opensandbox" api-up 8>&-
OPENSANDBOX_KUBE_TEST="$work" "$opensandbox" kube-test
