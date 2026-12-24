#!/usr/bin/env bash
# 只负责补齐集群和本地存储，沙箱发布及运行仍使用 Kubernetes 安装流程。
set -euo pipefail
umask 077
mkdir -p "$OPENSANDBOX_STATE"
exec 9>"$OPENSANDBOX_STATE/single.lock"
flock -n 9 || { echo '单机安装正在执行'; exit 1; }
touch "$OPENSANDBOX_STATE/single-node"
version=v1.36.8%2Bk3s1
fetch(){
  local path=$1 hash=$2
  if ! echo "$hash  $path" | sha256sum --status -c - 2>/dev/null; then
    curl -fsSL --retry 3 --max-time 900 "https://github.com/k3s-io/k3s/releases/download/$version/${path##*/}" -o "$path.part"
    echo "$hash  $path.part" | sha256sum -c -
    mv "$path.part" "$path"
  fi
}
install -m 0644 deploy/opensandbox-runner.apparmor /etc/apparmor.d/opensandbox-runner
apparmor_parser -r /etc/apparmor.d/opensandbox-runner
echo '安装单节点 Kubernetes'
images=/var/lib/rancher/k3s/agent/images
mkdir -p "$images"
fetch /usr/local/bin/k3s 6f549a6b19f92a3626de9490ac63ae5286504e42de05aca58de85a7d95ac0ae8
chmod 755 /usr/local/bin/k3s
fetch "$images/k3s-airgap-images-amd64.tar.zst" f4d8b877350eac327e5851826317efc9e884339d558bc842d28a112f4230b3e6
cat >/etc/systemd/system/k3s.service <<'UNIT'
[Unit]
Description=OpenSandbox single-node Kubernetes
After=network-online.target
Wants=network-online.target
[Service]
Type=notify
Delegate=yes
KillMode=process
LimitNOFILE=1048576
TasksMax=infinity
Restart=always
RestartSec=5
TimeoutStartSec=300
ExecStart=/usr/local/bin/k3s server --disable traefik,servicelb,local-storage --node-label opensandbox.io/runtime=gvisor --write-kubeconfig-mode 600
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now k3s
export KUBECONFIG=/etc/rancher/k3s/k3s.yaml
k(){ k3s kubectl "$@"; }
k wait --for=create nodes -l opensandbox.io/runtime=gvisor --timeout=120s
k wait --for=condition=Ready nodes -l opensandbox.io/runtime=gvisor --timeout=180s
host=$(k get nodes -o json | jq -er 'select(.items|length==1)|.items[0].metadata.labels["kubernetes.io/hostname"]')
export OPENSANDBOX_K8S_NAMESPACE=opensandbox-sandboxes OPENSANDBOX_SINGLE_NODE=1 OPENSANDBOX_REGION=local
# BusyBox 1.37.0-musl 为静态构建，避免 glibc 镜像的 /lib64 链接与运行层目录冲突。
export OPENSANDBOX_K8S_BOOTSTRAP_IMAGE=docker.io/library/busybox@sha256:ab3c17bffe320906cb217e1ef8d840a2c188a4a133b53216f6f10acb6360981d
# 同一节点的多个 Pod 共用 RWO。显式绑定避免发布器创建前 PVC 一直 Pending。
mkdir -p /var/lib/opensandbox/images
k apply -f - <<YAML
apiVersion: v1
kind: Namespace
metadata:
  name: opensandbox-sandboxes
  labels:
    app.kubernetes.io/managed-by: opensandbox
---
apiVersion: v1
kind: PersistentVolume
metadata:
  name: opensandbox-local-images
spec:
  capacity: {storage: 20Gi}
  accessModes: [ReadWriteOnce]
  persistentVolumeReclaimPolicy: Retain
  storageClassName: ""
  claimRef: {namespace: opensandbox-sandboxes, name: opensandbox-images}
  local: {path: /var/lib/opensandbox/images}
  nodeAffinity:
    required:
      nodeSelectorTerms:
      - matchExpressions:
        - {key: kubernetes.io/hostname, operator: In, values: ["$host"]}
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: opensandbox-images
  namespace: opensandbox-sandboxes
spec:
  accessModes: [ReadWriteOnce]
  volumeName: opensandbox-local-images
  storageClassName: ""
  resources:
    requests: {storage: 20Gi}
YAML
k -n opensandbox-sandboxes wait --for=jsonpath='{.status.phase}'=Bound pvc/opensandbox-images --timeout=60s
bash deploy/ack/install.sh 9>&-
./opensandbox doctor
./opensandbox smoke
echo '安装完成。在仓库根目录执行 sudo ./opensandbox link 或 sudo ./opensandbox admin 获取一次性登录链接。'
