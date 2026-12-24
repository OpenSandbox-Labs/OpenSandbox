#!/usr/bin/env bash
# 仅为运行环境预置一个空的专用 NAS。工作盘和客户文件不经过发布卷。
set -euo pipefail
ns=${RELAY_K8S_NAMESPACE:-relay-sandboxes}
server=${RELAY_NAS_SERVER:?指定该 VPC 专用的 NAS 挂载点}
[[ $ns =~ ^[a-z0-9][a-z0-9-]{0,45}$ && $server =~ ^[[:alnum:]-]+\.[a-z0-9-]+\.nas\.aliyuncs\.com$ ]] || exit 2
claim=relay-images
pv="$ns-$claim"
kubectl apply --server-side --field-manager=relay-install -f - <<EOF
apiVersion: v1
kind: PersistentVolume
metadata:
  name: $pv
  labels:
    app.kubernetes.io/managed-by: relay
spec:
  accessModes: [ReadWriteMany]
  capacity: {storage: 10Gi}
  storageClassName: ""
  persistentVolumeReclaimPolicy: Retain
  claimRef:
    name: $claim
    namespace: $ns
  mountOptions: ["vers=3","proto=tcp","nolock","noresvport","hard","timeo=600","retrans=2"]
  csi:
    driver: nasplugin.csi.alibabacloud.com
    volumeHandle: $pv
    volumeAttributes:
      server: "$server"
      path: "/"
---
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  namespace: $ns
  name: $claim
  labels:
    app.kubernetes.io/managed-by: relay
spec:
  volumeName: $pv
  storageClassName: ""
  accessModes: [ReadWriteMany]
  resources: {requests: {storage: 10Gi}}
EOF
kubectl -n "$ns" wait --for=jsonpath='{.status.phase}'=Bound "pvc/$claim" --timeout=60s
