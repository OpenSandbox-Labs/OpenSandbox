#!/usr/bin/env bash
# 仅在独立验收目录执行，输入文件只读，跨机流量均经 SSH 回环隧道。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
# pressure 只做真实内存水位下的自动迁移，不向云端请求机器停启。
mode=${1:-takeover}
[[ $mode == takeover || $mode == pressure ]]
input=$PWD/.cache/physical-input
export PHYSICAL_SOURCE=$(<"$input/source.id")
target=$(<"$input/target.id")
ip=$(<"$input/source.ip")
[[ $PHYSICAL_SOURCE =~ ^i-[a-z0-9]+$ && $target == "$(< /var/lib/cloud/data/instance-id)" && $PHYSICAL_SOURCE != "$target" ]]
[[ $ip =~ ^[0-9.]+$ ]]
export PHYSICAL_DIR=$PWD/.cache/physical-$PHYSICAL_SOURCE
if [[ $mode == pressure ]]; then PHYSICAL_DIR=$(mktemp -d "$PWD/.cache/physical-pressure.XXXXXXXX"); else mkdir "$PHYSICAL_DIR"; fi
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export COMPOSE_PROJECT_NAME=oscihost${OPENSANDBOX_NAMESPACE##*_}
export OPENSANDBOX_STATE=$PHYSICAL_DIR/state OPENSANDBOX_NODE=node-b
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_PG_PORT=${OPENSANDBOX_PG_PORT:-35436} OPENSANDBOX_REDIS_PORT=${OPENSANDBOX_REDIS_PORT:-36383}
export OPENSANDBOX_PORT=46601 OPENSANDBOX_WORKER_PORT=46602 OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_URL=http://127.0.0.1:46601
export OPENSANDBOX_ARTIFACT_PORT=46603 OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:46603 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
export OPENSANDBOX_RECOVERY_KEY_FILE=$PHYSICAL_DIR/recovery.key
unset OPENSANDBOX_CONFIG_DIR OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_POOL_ID OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS
bin=target/debug/opensandbox
cg=/sys/fs/cgroup/$OPENSANDBOX_NAMESPACE
remote=/root/$OPENSANDBOX_NAMESPACE
socket=/tmp/$OPENSANDBOX_NAMESPACE.sock
host=root@$ip
sshcmd=(ssh -F none -i "$input/source.key" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=10 -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$input/known_hosts" -o GlobalKnownHostsFile=none -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -S "$socket")
run(){ "${sshcmd[@]}" "$host" "$@"; }
[[ $(run 'cat /var/lib/cloud/data/instance-id') == "$PHYSICAL_SOURCE" ]]
[[ -z $(ss -H -lnt '( sport >= :46601 and sport <= :46604 )') ]]
mkdir -p "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
cp .state/{pg-user,redis-token,session.key,worker.key,admin.key,demo.key,other.key} "$OPENSANDBOX_STATE/"
openssl rand -hex 32 > "$OPENSANDBOX_RECOVERY_KEY_FILE"
distribution=$(mktemp -d "$PWD/.cache/regression.XXXXXXXX")
export OPENSANDBOX_REMOTE_WORKER=0 OPENSANDBOX_DISTRIBUTION_MODE=local OPENSANDBOX_DISTRIBUTION_DIR="$distribution/.state/distribution"
export OPENSANDBOX_DISTRIBUTION_SIGNING_KEY="$distribution/key" OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY="$distribution/pub"
cleanup(){
  local rc=$?
  trap - EXIT
  "$bin" api-down || rc=1
  "$bin" worker-down || rc=1
  if [[ $mode == pressure && -d $cg-node-b ]]; then rmdir "$cg-node-b" || rc=1; fi
  if [[ -f $PHYSICAL_DIR/remote ]]; then
    # 重启后原隧道已断，待 SSH 恢复并再次核验源机身份后只清理本次目录。
    for i in {1..30}; do
      if [[ $(run 'cat /var/lib/cloud/data/instance-id' 2>/dev/null) == "$PHYSICAL_SOURCE" ]];then
        run "cd $remote && if test -e worker.sh; then bash worker.sh worker-down && bash worker.sh clean; fi && cd /root && rm -rf --one-file-system -- $remote && { test ! -d $cg-node-a || rmdir $cg-node-a; }" && rm "$PHYSICAL_DIR/remote"
        break
      fi
      sleep 4
    done
    [[ ! -e $PHYSICAL_DIR/remote ]] || rc=1
  fi
  "${sshcmd[@]}" -O exit "$host" 2>/dev/null || :
  "$bin" clean-test || rc=1
  bash deploy/volumes.sh unmount || rc=1
  OPENSANDBOX_STATE="$distribution/.state" OPENSANDBOX_REMOTE_WORKER=0 bash tests/worker-clean.sh &&
    rm -rf --one-file-system -- "$distribution" || rc=1
  docker compose down -v --timeout 3 || rc=1
  rm -f "$OPENSANDBOX_RECOVERY_KEY_FILE"
  if [[ $rc == 0 ]];then rm -rf --one-file-system -- "$OPENSANDBOX_STATE";fi
  exit "$rc"
}
trap cleanup EXIT
bash deploy/volumes.sh xfs
bash deploy/distribution.sh init
docker compose up -d minio --wait --wait-timeout 90
docker compose run --rm -T --no-deps -e BUCKET=opensandbox init-artifacts
for k in artifact-access artifact-secret; do
  docker compose run --rm -T --no-deps --entrypoint cat init-artifacts "/keys/$k" > "$OPENSANDBOX_STATE/$k"
done
# 先由本机发布镜像，随即停掉本机 Worker，确保首个沙箱只能落在源机。
"$bin" worker-up
"$bin" worker-down
# 迁移预检和交接由源 Worker 发起，需要双向可达的 Worker 回环端口。
forwards=()
if [[ $mode == pressure ]]; then forwards=(-R 127.0.0.1:46602:127.0.0.1:46602); fi
"${sshcmd[@]}" "${forwards[@]}" -M -fNT -o ExitOnForwardFailure=yes -L 127.0.0.1:46604:127.0.0.1:46604 \
  -R 127.0.0.1:45611:127.0.0.1:"$OPENSANDBOX_PG_PORT" -R 127.0.0.1:45612:127.0.0.1:"$OPENSANDBOX_REDIS_PORT" \
  -R 127.0.0.1:45613:127.0.0.1:46603 "$host"
run "umask 077; mkdir $remote"
touch "$PHYSICAL_DIR/remote"
stage=$PHYSICAL_DIR/pack
mkdir "$stage"
bash deploy/worker-pack.sh | tar -C "$stage" -xz
rm -rf "$stage/.cache/desktop"
# 源机没有本机 runsc 缓存的符号链接目标，传输实际二进制并由 Worker 核对摘要。
if [[ -L $stage/.cache/runsc ]]; then
  rm "$stage/.cache/runsc"
  # 与 rootfs 安装权限一致，避免私有归档的 umask 阻止降权后的 runsc 子进程执行。
  install -m 0755 .cache/runsc "$stage/.cache/runsc"
fi
if [[ $mode == pressure ]]; then
  cp "$(command -v node)" "$stage/node"
  cp tests/pressure-probe.mjs "$stage/"
fi
cp "$OPENSANDBOX_RECOVERY_KEY_FILE" "$stage/recovery.key"
cp tests/worker-clean.sh "$stage/"
cat > "$stage/worker.sh" <<SCRIPT
set -eu
export OPENSANDBOX_STATE=$remote/.state OPENSANDBOX_NAMESPACE=$OPENSANDBOX_NAMESPACE OPENSANDBOX_NODE=node-a
export OPENSANDBOX_XFS_ROOT=$remote/.state/xfs
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_WORKER_PORT=46604 OPENSANDBOX_WORKER_BIND=127.0.0.1 OPENSANDBOX_PG_PORT=45611 OPENSANDBOX_REDIS_PORT=45612
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:45613 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
export OPENSANDBOX_REMOTE_WORKER=1 OPENSANDBOX_DISTRIBUTION_MODE=local OPENSANDBOX_DISTRIBUTION_DIR=$remote/.state/distribution
export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$remote/.state/distribution.pub
export OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS=$(if [[ $mode == pressure ]]; then echo 0; else echo 30; fi) OPENSANDBOX_RECOVERY_KEY_FILE=$remote/recovery.key
if [[ \$1 == clean ]]; then bash deploy/volumes.sh unmount; exec bash worker-clean.sh; fi
if [[ \$1 == worker-up ]]; then bash deploy/volumes.sh xfs; fi
exec target/debug/opensandbox "\$@"
SCRIPT
base=$(<.cache/image)
cache=${PHYSICAL_CACHE:-/opt/opensandbox-worker}
[[ $cache =~ ^/opt/opensandbox-worker[.a-zA-Z0-9_-]*$ ]]
[[ $base =~ ^[a-f0-9]{64}$ ]]
# 只复用相同二进制的传输，源机从独立制品桶按公钥验签并挂载基础镜像。
rsync -azc --copy-dest=$cache -e "${sshcmd[*]}" "$stage/" "$host:$remote/"
rm -rf -- "$stage"
run "cd $remote && mkdir -p .state/runs/$OPENSANDBOX_NAMESPACE && bash worker.sh worker-up && findmnt -n --mountpoint $remote/.state/distribution/scoped/public/roots/$base -t overlay -O ro"
if [[ $mode == pressure ]]; then
  # 首次校验和下载在限额外完成，以免把发布流量计入运行时内存压力。
  run "cd $remote && bash worker.sh worker-down"
  # 只操作本次随机命名的 cgroup，memory.high 模拟受限节点，始终保留额外的硬限制余量。
  group() {
    mkdir "$1"
    echo 1610612736 > "$1/memory.max"
    echo 1073741824 > "$1/memory.high"
    echo 0 > "$1/memory.swap.max"
  }
  group "$cg-node-b"
  (echo "$BASHPID" > "$cg-node-b/cgroup.procs"; "$bin" worker-up)
  run "set -eu; $(declare -f group); group $cg-node-a; cd $remote; echo \$\$ > $cg-node-a/cgroup.procs; exec bash worker.sh worker-up"
  "$bin" api-up
  node tests/pressure-live.mjs
  exit 0
fi
"$bin" api-up
node tests/physical-takeover.mjs
