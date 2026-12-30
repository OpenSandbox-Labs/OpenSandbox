#!/usr/bin/env bash
# 仅在本次创建的私有 Compose 项目上注入故障。绝不复用外部传入的数据源、目录或端口。
set -Eeuo pipefail
trap 'echo "演练失败，检查 $BASH_SOURCE 第 $LINENO 行" >&2' ERR
umask 077
cd "$(dirname "$0")/.."
bin=$PWD/target/debug/opensandbox
[[ $EUID == 0 && -x $bin && -f .cache/image ]]
exec 9>.cache/disaster.lock
flock -n 9
unset OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_TLS_PUBLIC_PORT
# 该演练在全量测试末尾，避开部署机的临时源端口段，防止先前的出站连接与容器发布的端口冲突。
export OPENSANDBOX_PG_PORT=28432 OPENSANDBOX_REDIS_PORT=29379 OPENSANDBOX_PORT=21287 OPENSANDBOX_WORKER_PORT=21290
export OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_NODE=node-local OPENSANDBOX_URL=http://127.0.0.1:21287
# 上轮服务关闭后可立即重跑。TIME_WAIT 不代表仍有业务持有监听端口。
if [[ -n $(ss -H -nta exclude time-wait "( sport = :$OPENSANDBOX_PG_PORT or sport = :$OPENSANDBOX_REDIS_PORT or sport = :$OPENSANDBOX_PORT or sport = :$OPENSANDBOX_WORKER_PORT )") ]]; then
  echo '演练端口被占用，未启动服务。' >&2; exit 1
fi
base=$(mktemp -d /tmp/opensandbox-dr.XXXXXXXX)
suffix=$(openssl rand -hex 6)
# 状态目录稍后会删除，已签名镜像的只读挂载沿用测试发布机目录。
export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:-$PWD/.state}/distribution}"
export OPENSANDBOX_STATE="$base/source" OPENSANDBOX_NAMESPACE="opensandbox_test_$suffix"
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
export OPENSANDBOX_XFS_SIZE_GIB=2
unset OPENSANDBOX_JUICEFS_ROOT
mkdir -m 700 "$OPENSANDBOX_STATE" "$OPENSANDBOX_STATE/runs"
echo "opensandbox-dr-$suffix" > "$OPENSANDBOX_STATE/project"
source deploy/recovery/compose.sh
src=$OPENSANDBOX_STATE
disk=$src/runs
node_dir=runs/$OPENSANDBOX_NAMESPACE/worker/$OPENSANDBOX_NODE
pg= redis= failed= mounted= started= created= lost_worker=
opensandbox() { "$bin" "$@" 9>&-; }
verify() {
  [[ $project == "opensandbox-dr-$suffix" && $(<"$src/project") == "$project" ]]
  [[ $(owned_service "$1") == "${!1}" ]]
}
stop_db() {
  verify "$1"
  failed=$1
  compose stop -t 5 "$1"
}
start_db() {
  verify "$1"
  compose start "$1"
  for _ in {1..120}; do
    if [[ $(daemon inspect -f '{{.State.Health.Status}}' "${!1}") == healthy ]]; then
      failed=
      return 0
    fi
    sleep .25
  done
  echo "$1 启动超时" >&2; return 1
}
own_mount() {
  [[ $(findmnt -nr -o FSTYPE,SOURCE -M "$disk") == "tmpfs $project" ]]
}
capacity() {
  own_mount
  # 调低专用 tmpfs 的容量上限即可触发低水位，宿主磁盘不写填充文件。
  mount -o "remount,nosuid,nodev,size=${1}m" "$disk"
}
recover_worker() {
  # Worker 的监听端口会先关闭。运行中的阻塞任务退出前，旧 PID 可能仍在回收。
  local pid
  read -r pid _ < "$src/runs/$OPENSANDBOX_NAMESPACE/worker-$OPENSANDBOX_NODE.pid"
  [[ $pid =~ ^[0-9]+$ ]]
  for _ in {1..300}; do [[ ! -e /proc/$pid/exe ]] && break; sleep .1; done
  opensandbox worker-up
  lost_worker=
}
shutdown_opensandbox() {
  opensandbox api-down
  opensandbox worker-down
  started=
}
cleanup() {
  local result=$?
  trap - EXIT
  if [[ -n $mounted ]]; then capacity 1024; fi
  if [[ -n $failed ]]; then start_db "$failed"; fi
  if [[ -n $started ]]; then
    # 断库可能已让 Worker 退出，重新接管同一份节点盘后再正常停止并释放客体挂载。
    if [[ -n $lost_worker ]]; then recover_worker; fi
    shutdown_opensandbox
  fi
  if [[ -n $mounted ]]; then own_mount; umount "$disk"; fi
  # 新旧节点使用各自的项目配额盘。还原验收不能借用源节点留下的工作目录。
  for state in "$src" "$base/restore"; do
    if [[ -d $state ]]; then
      OPENSANDBOX_STATE=$state OPENSANDBOX_XFS_ROOT=$state/xfs bash deploy/volumes.sh unmount
    fi
  done
  export OPENSANDBOX_STATE=$src
  if [[ -n $created ]]; then
    [[ -n $pg ]] || pg=$(owned_service pg)
    [[ -n $redis ]] || redis=$(owned_service redis)
    verify pg
    verify redis
    compose down --volumes --timeout 5
  fi
  [[ $base =~ ^/tmp/opensandbox-dr\.[a-zA-Z0-9]{8}$ && $(stat -c '%a %u' "$base") == '700 0' ]]
  ! grep -Fq " $base/" /proc/self/mountinfo || { echo '存在残留挂载，保留目录' >&2; exit 1; }
  rm -rf --one-file-system -- "$base"
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
bash deploy/volumes.sh xfs
for secret in pg-root pg-user redis-token worker.key admin.key session.key demo.key other.key; do
  openssl rand -hex 32 > "$src/$secret"
done
printf 'requirepass %s\nmaxmemory 128mb\nmaxmemory-policy noeviction\nsave ""\nappendonly no\n' \
  "$(<"$src/redis-token")" > "$src/redis.conf"
chmod 0444 "$src/pg-root" "$src/pg-user" "$src/redis.conf"
[[ -z $(daemon ps -aq --filter "label=com.docker.compose.project=$project") ]]
[[ -z $(daemon volume ls -q --filter "name=^${project}_opensandbox-db$") ]]
[[ -z $(daemon network ls -q --filter "name=^${project}_default$") ]]
mount -t tmpfs -o mode=0700,size=1024m,nosuid,nodev "$project" "$disk"
mounted=1
own_mount
created=1
compose create --pull never --no-build pg redis
pg=$(owned_service pg)
redis=$(owned_service redis)
start_db pg
start_db redis
started=1
opensandbox worker-up
opensandbox api-up
check() { node tests/disaster.mjs "$1" "$base"; }
now() { date +%s%3N; }

check seed
stop_db redis
check redis-down
t=$(now)
start_db redis
check redis-up
echo "PASS Redis 恢复至重新登录并核对实例 $(( $(now) - t )) ms"

# 必须等客体已写入日志再断库，才能证明恢复时没有重复派发。
check inflight &
task=$!
sid=$(jq -er '.sid' "$base/proof")
[[ $sid =~ ^[a-zA-Z0-9_-]+$ ]]
journal=$OPENSANDBOX_XFS_ROOT/$OPENSANDBOX_NAMESPACE/$OPENSANDBOX_NODE/work/$sid/journal
for _ in {1..200}; do [[ -s $journal ]] && break; sleep .03; done
[[ $(<"$journal") == started ]]
stop_db pg
lost_worker=1
check pg-down
wait "$task"
t=$(now)
start_db pg
check pg-no-worker
recover_worker
check pg-up
echo "PASS PG 恢复至 Worker 重新接管并核对单次写入 $(( $(now) - t )) ms"

capacity 64
check disk
capacity 1024
check pause
shutdown_opensandbox
backup=$base/backup
mkdir "$backup"
bash deploy/recovery/postgres.sh backup "$backup/postgres"
# 卷登记同时绑定项目号和 inode。停机后备份整个稀疏盘，逐文件复制会破坏归属记录。
bash deploy/volumes.sh unmount
cp --sparse=always --reflink=auto "$src"/xfs.{img,uuid} "$backup/"
bash deploy/volumes.sh xfs
mkdir -p "$backup/node/$sid"
rsync -a --one-file-system "$src/$node_dir/identity" "$backup/node/"
rsync -a --one-file-system "$src/$node_dir/$sid/snapshot" "$backup/node/$sid/"
install -m 0600 "$src/session.key" "$base/escrow.key"
install -m 0600 "$src/runs/$OPENSANDBOX_NAMESPACE/checkpoint-keys/$OPENSANDBOX_NODE.json" "$base/escrow-checkpoint.json"
started=1
opensandbox worker-up
opensandbox api-up
check after
shutdown_opensandbox
# 还原盘沿用原 UUID，同一时刻只能挂载一份。
bash deploy/volumes.sh unmount
own_mount
umount "$disk"
mounted=
cp -a "$backup/postgres" "$base/damaged"
echo damaged >> "$base/damaged/postgres.dump"
if bash deploy/recovery/postgres.sh restore "$base/damaged" > "$base/rejected" 2>&1; then
  echo '损坏的归档未被拒绝' >&2; exit 1
fi
grep -q '归档校验未通过' "$base/rejected"

# 原库保留，向同一隔离集群的新库还原，节点盘也换到独立目录。源实例停止后才复用端口。
t=$(now)
target=$(bash deploy/recovery/postgres.sh restore "$backup/postgres")
[[ $target =~ ^opensandbox_restore_[a-f0-9]{16}$ ]]
stop_db redis
start_db redis
dst=$base/restore
mkdir -m 700 -p "$dst/$node_dir"
cp --sparse=always --reflink=auto "$backup"/xfs.{img,uuid} "$dst/"
rsync -a "$backup/node/" "$dst/$node_dir/"
install -m 0600 "$base/escrow.key" "$dst/session.key"
mkdir -m 0700 "$dst/runs/$OPENSANDBOX_NAMESPACE/checkpoint-keys"
install -m 0600 "$base/escrow-checkpoint.json" "$dst/runs/$OPENSANDBOX_NAMESPACE/checkpoint-keys/$OPENSANDBOX_NODE.json"
for secret in redis-token admin.key demo.key other.key worker.key; do
  install -m 0600 "$src/$secret" "$dst/$secret"
done
export OPENSANDBOX_STATE=$dst OPENSANDBOX_DATABASE_URL="postgres://opensandbox:$(<"$src/pg-user")@127.0.0.1:$OPENSANDBOX_PG_PORT/$target"
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
bash deploy/volumes.sh xfs
started=1
opensandbox worker-up
opensandbox api-up
check verify
echo "PASS 新库、独立节点目录还原至实例可用 $(( $(now) - t )) ms"
shutdown_opensandbox
