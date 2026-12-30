#!/usr/bin/env bash
# 使用独立 Compose 测试栈的数据库与 S3，真实启动两个不同节点、独立数据盘和镜像缓存。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ ${COMPOSE_PROJECT_NAME:-} == osci* && $OPENSANDBOX_ARTIFACT_ENDPOINT == http://127.0.0.1:* ]]
export OPENSANDBOX_DISTRIBUTION_MODE=local
unset OPENSANDBOX_JUICEFS_ROOT
tmp=$(mktemp -d "$PWD/.cache/takeover.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
bash deploy/worker-pack.sh | tar -C "$tmp" -xz
[[ -s $tmp/.state/distribution.pub && ! -e $tmp/scoped && ! -e $tmp/.state/distribution ]]
export OPENSANDBOX_STATE=$(realpath "${OPENSANDBOX_STATE:-.state}")
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_PORT=43161 OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_URL=http://127.0.0.1:43161
export OPENSANDBOX_NODE=node-a OPENSANDBOX_WORKER_PORT=43162
bin=target/debug/opensandbox
cleanup_script=$PWD/tests/worker-clean.sh
mkdir -p "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
openssl rand -hex 32 > "$tmp/shared.key"
openssl rand -hex 32 > "$tmp/other.key"
a(){ OPENSANDBOX_RECOVERY_KEY_FILE="$tmp/shared.key" "$bin" "$@"; }
b() (
  cd "$tmp"
  # 接管端只能持有纳管包的公钥，禁止继承源节点缓存、密钥目录或签名权限。
  unset OPENSANDBOX_DISTRIBUTION_SIGNING_KEY OPENSANDBOX_CONFIG_DIR
  export OPENSANDBOX_STATE="$tmp/.state" OPENSANDBOX_NODE=node-b OPENSANDBOX_WORKER_PORT=43163
  export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
  export OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_DISTRIBUTION_DIR="$tmp/.state/distribution"
  export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY="$tmp/.state/distribution.pub" OPENSANDBOX_RECOVERY_KEY_FILE="$tmp/$1.key"
  case $2 in
    xfs) bash deploy/volumes.sh xfs ;;
    clean) bash deploy/volumes.sh unmount && bash "$cleanup_script" ;;
    *) "$bin" "$2" ;;
  esac
)
# 压力演练只约束独占的 Worker 子组，不改宿主和其他测试的内存上限。
groups=()
cleanup(){
  if [[ -n ${proxy:-} ]]; then
    kill "$proxy" 2>/dev/null || :
    wait "$proxy" || :
  fi
  "$bin" api-down
  a worker-down
  b shared worker-down
  "$bin" clean-test
  b shared clean
  rm -rf --one-file-system -- "$tmp"
  if (( ${#groups[@]} )); then rmdir -- "${groups[@]}"; fi
}
trap cleanup EXIT
# 源盘由上层验收栈持有。接管端必须使用另一块测试盘，工作文件只能由检查点恢复。
bash deploy/volumes.sh xfs
b shared xfs
if [[ ${1:-} == pressure-live ]]; then
  [[ $EUID == 0 && -w /sys/fs/cgroup && -f /sys/fs/cgroup/cgroup.controllers ]]
  # 先让两端通过真实对象存储装载镜像，避免首次下载与校验的文件缓存占满压力演练的 1 GiB 父组。
  a worker-up
  a worker-down
  b shared worker-up
  b shared worker-down
  for which in node-a node-b; do
    cg="/sys/fs/cgroup/$OPENSANDBOX_NAMESPACE-$which"
    mkdir "$cg"
    groups+=("$cg")
    echo $((1536*1024*1024)) > "$cg/memory.max"
    echo $((1024*1024*1024)) > "$cg/memory.high"
    echo 0 > "$cg/memory.swap.max"
  done
  (echo "$BASHPID" > "${groups[0]}/cgroup.procs"; a worker-up)
  "$bin" api-up
  (echo "$BASHPID" > "${groups[1]}/cgroup.procs"; b shared worker-up)
  node tests/pressure-live.mjs "$tmp"
  exit 0
fi
if [[ ${1:-} == pressure ]]; then
  node tests/pressure-store.mjs "$tmp" &
  proxy=$!
  for ((retry=0;retry<100;retry++)); do
    if [[ -s "$tmp/port" ]]; then break; fi
    sleep 0.05
  done
  port=$(cat "$tmp/port")
  export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:$port
  export OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT=$OPENSANDBOX_ARTIFACT_ENDPOINT
fi
a worker-up
"$bin" api-up
if [[ ${1:-} == pressure ]]; then
  b shared worker-up
  node tests/pressure-migration.mjs "$tmp"
  node tests/pressure-faults.mjs "$tmp"
  exit 0
fi
node tests/worker-takeover.mjs create "$tmp"
a worker-down
b other worker-up
node tests/worker-takeover.mjs denied "$tmp"
b other worker-down
b shared worker-up
node tests/worker-takeover.mjs restore "$tmp"
b shared worker-down
a worker-up
node tests/worker-takeover.mjs return "$tmp"
b shared worker-up
node tests/recovery-points.mjs
