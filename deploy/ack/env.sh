# 共享给 ./opensandbox 与 ACK 验收脚本。运行时只读取允许的字段，绝不执行配置文件中的命令。
ack_load() {
  local key value dir="$OPENSANDBOX_STATE/ack"
  # 同机迁移只保留监听地址和地域。运行时不需要集群凭据，不能静默选择两个执行后端。
  if [[ -f $OPENSANDBOX_STATE/local ]]; then
    [[ ! -e $dir/runtime ]] || { echo '本机与集群配置同时存在，请核对部署目录' >&2; return 1; }
    while IFS='=' read -r key value; do
      case "$key" in
        OPENSANDBOX_PORT|OPENSANDBOX_WORKER_PORT|OPENSANDBOX_TLS_PORT|OPENSANDBOX_PG_PORT|OPENSANDBOX_REDIS_PORT|OPENSANDBOX_EXPORTER_PORT|OPENSANDBOX_REGION|\
        OPENSANDBOX_PROMETHEUS_PORT|OPENSANDBOX_NODE_EXPORTER_PORT|OPENSANDBOX_GRAFANA_PORT|OPENSANDBOX_ALERTMANAGER_PORT|OPENSANDBOX_WITH_MONITOR)
          export "$key=$value" ;;
        *) echo '本机运行配置包含未知字段' >&2; return 1 ;;
      esac
    done < "$OPENSANDBOX_STATE/local"
    export OPENSANDBOX_EXECUTOR=local
    return 0
  fi
  [[ -f $dir/runtime ]] || return 0
  while IFS='=' read -r key value; do
    case "$key" in
      OPENSANDBOX_SINGLE_NODE|OPENSANDBOX_VPA|OPENSANDBOX_K8S_NAMESPACE|OPENSANDBOX_K8S_BOOTSTRAP_IMAGE|OPENSANDBOX_K8S_IMAGE_PVC|OPENSANDBOX_K8S_NODEPOOL|OPENSANDBOX_K8S_CONTROLLER|OPENSANDBOX_REGION|\
      OPENSANDBOX_PORT|OPENSANDBOX_WORKER_PORT|OPENSANDBOX_TLS_PORT|OPENSANDBOX_PG_PORT|OPENSANDBOX_REDIS_PORT|OPENSANDBOX_EXPORTER_PORT|\
      OPENSANDBOX_PROMETHEUS_PORT|OPENSANDBOX_NODE_EXPORTER_PORT|OPENSANDBOX_GRAFANA_PORT|OPENSANDBOX_ALERTMANAGER_PORT|OPENSANDBOX_WITH_MONITOR)
        export "$key=$value" ;;
      *) echo 'ACK 运行配置包含未知字段' >&2; return 1 ;;
    esac
  done < "$dir/runtime"
  export KUBECONFIG="$dir/access" OPENSANDBOX_EXECUTOR=kubernetes OPENSANDBOX_KUBECTL="$PWD/.cache/kube/kubectl"
  export PATH="$PWD/.cache/kube:$PATH"
}
ack_load
