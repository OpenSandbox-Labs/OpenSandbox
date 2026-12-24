# 共享给 ./relay 与 ACK 验收脚本。运行时只读取允许的字段，绝不执行配置文件中的命令。
ack_load() {
  local key value dir="$RELAY_STATE/ack"
  # 同机迁移只保留监听地址和地域。运行时不需要集群凭据，不能静默选择两个执行后端。
  if [[ -f $RELAY_STATE/local ]]; then
    [[ ! -e $dir/runtime ]] || { echo '本机与集群配置同时存在，请核对部署目录' >&2; return 1; }
    while IFS='=' read -r key value; do
      case "$key" in
        RELAY_PORT|RELAY_WORKER_PORT|RELAY_TLS_PORT|RELAY_PG_PORT|RELAY_REDIS_PORT|RELAY_EXPORTER_PORT|RELAY_REGION|\
        RELAY_PROMETHEUS_PORT|RELAY_NODE_EXPORTER_PORT|RELAY_GRAFANA_PORT|RELAY_ALERTMANAGER_PORT|RELAY_WITH_MONITOR)
          export "$key=$value" ;;
        *) echo '本机运行配置包含未知字段' >&2; return 1 ;;
      esac
    done < "$RELAY_STATE/local"
    export RELAY_EXECUTOR=local
    return 0
  fi
  [[ -f $dir/runtime ]] || return 0
  while IFS='=' read -r key value; do
    case "$key" in
      RELAY_SINGLE_NODE|RELAY_VPA|RELAY_K8S_NAMESPACE|RELAY_K8S_BOOTSTRAP_IMAGE|RELAY_K8S_IMAGE_PVC|RELAY_K8S_NODEPOOL|RELAY_K8S_CONTROLLER|RELAY_REGION|\
      RELAY_PORT|RELAY_WORKER_PORT|RELAY_TLS_PORT|RELAY_PG_PORT|RELAY_REDIS_PORT|RELAY_EXPORTER_PORT|\
      RELAY_PROMETHEUS_PORT|RELAY_NODE_EXPORTER_PORT|RELAY_GRAFANA_PORT|RELAY_ALERTMANAGER_PORT|RELAY_WITH_MONITOR)
        export "$key=$value" ;;
      *) echo 'ACK 运行配置包含未知字段' >&2; return 1 ;;
    esac
  done < "$dir/runtime"
  export KUBECONFIG="$dir/access" RELAY_EXECUTOR=kubernetes RELAY_KUBECTL="$PWD/.cache/kube/kubectl"
  export PATH="$PWD/.cache/kube:$PATH"
}
ack_load
