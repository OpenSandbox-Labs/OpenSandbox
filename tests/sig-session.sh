#!/usr/bin/env bash
# 仅在独立命名空间验证上游控制器，创建一块临时云盘，外层负责销毁。
set -euo pipefail
: "${NS:?需要临时命名空间}" "${IMAGE:?需要带 sh 的镜像}"
k(){ kubectl -n "$NS" "$@"; }
sb=sandboxes.agents.x-k8s.io/state-check
kubectl get crd sandboxes.agents.x-k8s.io -o json |
  jq -e '.spec.versions[] | select(.name=="v1beta1") | .subresources.scale == null'
echo 'PASS Sandbox v1beta1 未注册 scale 子资源'
k create -f - <<YAML
apiVersion: agents.x-k8s.io/v1beta1
kind: Sandbox
metadata:
  name: state-check
spec:
  operatingMode: Running
  podTemplate:
    metadata:
      labels:
        opensandbox-test: state-check
    spec:
      terminationGracePeriodSeconds: 1
      automountServiceAccountToken: false
      containers:
        - name: runtime
          image: "$IMAGE"
          resources:
            requests: {cpu: 100m, memory: 64Mi}
            limits: {cpu: 100m, memory: 64Mi}
          resizePolicy:
            - {resourceName: cpu, restartPolicy: NotRequired}
            - {resourceName: memory, restartPolicy: NotRequired}
          command: ["sh","-c"]
          args:
            - |
              # 令牌仅保存在运行中 shell 的变量里，信号触发时输出给测试端。
              nonce=\$(cat /proc/sys/kernel/random/uuid)
              trap 'echo "\$nonce"' USR1
              while :; do sleep 1; done
          volumeMounts:
            - {name: work, mountPath: /work}
  volumeClaimTemplates:
    - metadata: {name: work}
      spec:
        storageClassName: ${STORAGE_CLASS:-alicloud-disk-topology-alltype}
        accessModes: [ReadWriteOnce]
        resources: {requests: {storage: 20Gi}}
YAML
ready(){
  k wait "$sb" --for=condition=Ready --timeout=300s
  pod=$(k get pods -l opensandbox-test=state-check -o json|jq -er '.items | select(length==1) | .[0].metadata.name')
  k wait pod/"$pod" --for=condition=Ready --timeout=90s
  uid=$(k get pod "$pod" -o jsonpath='{.metadata.uid}')
}
read_ram(){
  k exec "$pod" -- sh -c 'kill -USR1 1; sleep 2'
  k logs "$pod" | tail -1 | grep -E '^[a-f0-9-]{36}$'
}
volume(){
  k get pvc -o json|jq -er '[.items[]|select(.status.phase=="Bound")]|select(length==1)|.[0].metadata.uid'
}
ready
first=$uid; disk=$(volume); ram=$(read_ram)
[[ $ram == "$(read_ram)" ]]
# 直接验证 VPA 最终调用的 resize 接口，不能据此声称 VPA 已经接入。
k patch pod "$pod" --subresource=resize --type=strategic -p '{"spec":{"containers":[{"name":"runtime","resources":{"requests":{"cpu":"200m"},"limits":{"cpu":"200m"}}}]}}'
k wait "pod/$pod" --for=jsonpath='{.status.containerStatuses[0].resources.limits.cpu}'=200m --timeout=90s
[[ $(read_ram) == "$ram" ]]
echo 'PASS SIG 管理的运行中 Pod 经 resize 从 100m 调整到 200m，进程变量保持'
k exec "$pod" -- sh -c 'echo opensandbox-proof >/work/proof; sync'
k patch "$sb" --type=merge -p '{"spec":{"operatingMode":"Suspended"}}'
k wait "$sb" --for=condition=Suspended --timeout=180s
[[ $(k get pods -l opensandbox-test=state-check -o json|jq '.items|length') == 0 ]]
[[ $(volume) == "$disk" ]]
echo 'PASS Suspended 后执行 Pod 为零，原 PVC 仍处于 Bound'
k patch "$sb" --type=merge -p '{"spec":{"operatingMode":"Running"}}'
ready
[[ "$uid" != "$first" && $(volume) == "$disk" ]]
[[ $(k exec "$pod" -- cat /work/proof) == opensandbox-proof ]]
[[ $(read_ram) != "$ram" ]]
cpu=$(k get pod "$pod" -o jsonpath='{.status.containerStatuses[0].resources.limits.cpu}')
echo "恢复后的 CPU 限制 $cpu"
[[ $cpu == 100m ]]
echo 'PASS 仅改 Pod 不改模板时，唤醒恢复到模板的 100m'
echo 'PASS Running 后新 Pod 挂回原 PVC，文件保留，原进程内存未延续'
