#!/usr/bin/env bash
# 仅在独立验收目录执行，输入文件只读，跨机流量均经 SSH 回环隧道。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
input=$PWD/.cache/physical-input
export PHYSICAL_SOURCE=$(<"$input/source.id")
target=$(<"$input/target.id")
ip=$(<"$input/source.ip")
[[ $PHYSICAL_SOURCE =~ ^i-[a-z0-9]+$ && $target == "$(< /var/lib/cloud/data/instance-id)" && $PHYSICAL_SOURCE != "$target" ]]
[[ $ip =~ ^[0-9.]+$ ]]
export PHYSICAL_DIR=$PWD/.cache/physical-$PHYSICAL_SOURCE
mkdir "$PHYSICAL_DIR"
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export COMPOSE_PROJECT_NAME=oscihost${OPENSANDBOX_NAMESPACE##*_}
export OPENSANDBOX_STATE=$PHYSICAL_DIR/state OPENSANDBOX_NODE=node-b
export OPENSANDBOX_PG_PORT=${OPENSANDBOX_PG_PORT:-35436} OPENSANDBOX_REDIS_PORT=${OPENSANDBOX_REDIS_PORT:-36383}
export OPENSANDBOX_PORT=46601 OPENSANDBOX_WORKER_PORT=46602 OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_URL=http://127.0.0.1:46601
export OPENSANDBOX_ARTIFACT_PORT=46603 OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:46603 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
export OPENSANDBOX_RECOVERY_KEY_FILE=$PHYSICAL_DIR/recovery.key
unset OPENSANDBOX_CONFIG_DIR OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_POOL_ID OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS
bin=target/debug/opensandbox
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
cleanup(){
  local rc=$?
  trap - EXIT
  "$bin" api-down || rc=1
  "$bin" worker-down || rc=1
  if [[ -f $PHYSICAL_DIR/remote ]]; then
    # 重启后原隧道已断，待 SSH 恢复并再次核验源机身份后只清理本次目录。
    for i in {1..30}; do
      if [[ $(run 'cat /var/lib/cloud/data/instance-id' 2>/dev/null) == "$PHYSICAL_SOURCE" ]];then
        run "cd $remote && { test ! -e worker.sh || bash worker.sh worker-down; } && cd /root && rm -rf -- $remote" && rm "$PHYSICAL_DIR/remote"
        break
      fi
      sleep 4
    done
    [[ ! -e $PHYSICAL_DIR/remote ]] || rc=1
  fi
  "${sshcmd[@]}" -O exit "$host" 2>/dev/null || :
  "$bin" clean-test || rc=1
  docker compose down -v --timeout 3 || rc=1
  rm -f "$OPENSANDBOX_RECOVERY_KEY_FILE"
  if [[ $rc == 0 ]];then rm -rf -- "$OPENSANDBOX_STATE";fi
  exit "$rc"
}
trap cleanup EXIT
docker compose up -d minio --wait --wait-timeout 90
docker compose run --rm -T --no-deps -e BUCKET=opensandbox init-artifacts
for k in artifact-access artifact-secret; do
  docker compose run --rm -T --no-deps --entrypoint cat init-artifacts "/keys/$k" > "$OPENSANDBOX_STATE/$k"
done
# 先由本机发布镜像，随即停掉本机 Worker，确保首个沙箱只能落在源机。
"$bin" worker-up
"$bin" worker-down
"${sshcmd[@]}" -M -fNT -o ExitOnForwardFailure=yes -L 127.0.0.1:46604:127.0.0.1:46604 \
  -R 127.0.0.1:45611:127.0.0.1:"$OPENSANDBOX_PG_PORT" -R 127.0.0.1:45612:127.0.0.1:"$OPENSANDBOX_REDIS_PORT" \
  -R 127.0.0.1:45613:127.0.0.1:46603 "$host"
run "umask 077; mkdir $remote"
touch "$PHYSICAL_DIR/remote"
stage=$PHYSICAL_DIR/pack
mkdir "$stage"
bash deploy/worker-pack.sh | tar -C "$stage" -xz
rm -rf "$stage/.cache/desktop"
cp "$OPENSANDBOX_RECOVERY_KEY_FILE" "$stage/recovery.key"
cat > "$stage/worker.sh" <<SCRIPT
set -eu
export OPENSANDBOX_STATE=$remote/.state OPENSANDBOX_NAMESPACE=$OPENSANDBOX_NAMESPACE OPENSANDBOX_NODE=node-a
export OPENSANDBOX_WORKER_PORT=46604 OPENSANDBOX_WORKER_BIND=127.0.0.1 OPENSANDBOX_PG_PORT=45611 OPENSANDBOX_REDIS_PORT=45612
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:45613 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
export OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS=30 OPENSANDBOX_RECOVERY_KEY_FILE=$remote/recovery.key
exec target/debug/opensandbox "\$@"
SCRIPT
base=$(<.cache/image)
cache=${PHYSICAL_CACHE:-/opt/opensandbox-worker}
[[ $cache =~ ^/opt/opensandbox-worker[.a-zA-Z0-9_-]*$ ]]
[[ $base =~ ^[a-f0-9]{64}$ ]]
# 只读复用纳管验收预热的同一镜像，不共享运行目录或密钥。
run "cd $remote && mkdir -p .cache/{images,oci} && cp -a $cache/.cache/images/$base .cache/images/ && cp -a $cache/.cache/oci/$base .cache/oci/"
rsync -azc --copy-dest=$cache -e "${sshcmd[*]}" "$stage/" "$host:$remote/"
rm -rf -- "$stage"
run "cd $remote && mkdir -p .state/runs/$OPENSANDBOX_NAMESPACE && bash worker.sh worker-up"
"$bin" api-up
node tests/physical-takeover.mjs
