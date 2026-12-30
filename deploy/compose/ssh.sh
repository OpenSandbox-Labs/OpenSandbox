#!/usr/bin/env bash
# 只有可信宿主机能安装 systemd 隧道。复用本机 Worker 的密钥，不导出管理密钥。
set -euo pipefail
set +x
cd "$(dirname "$0")/../.."
[[ $EUID == 0 && -d /run/systemd/system ]] || { echo '需要在 systemd 管控宿主机以 root 执行' >&2; exit 1; }
[[ $# -ge 2 && $# -le 4 ]] || { echo 'worker-add IP USER [PORT [POOL]]' >&2; exit 2; }
export OPENSANDBOX_STATE=${OPENSANDBOX_STATE:-$PWD/.state/compose-worker}
# 使用正在运行的 Compose 配置，确保反向隧道与格式化时写入的 MinIO 端口一致。
for name in PG_PORT REDIS_PORT ARTIFACT_ENDPOINT; do
  value=$(docker compose exec -T api printenv "OPENSANDBOX_$name" </dev/null)
  export "OPENSANDBOX_$name=$value"
done
export OPENSANDBOX_JUICEFS_ROOT=${OPENSANDBOX_JUICEFS_ROOT:-$OPENSANDBOX_STATE/juicefs}
bash deploy/worker-pack.sh --check
# 交互输入禁回显，自动化仅接受标准输入。密码不进入进程参数或环境。
if [[ -t 0 ]]; then
  IFS= read -rs -p 'SSH password: ' password
  printf '\n' >&2
  printf '%s\n' "$password" | target/debug/opensandbox worker-add "$@"
else
  exec target/debug/opensandbox worker-add "$@"
fi
