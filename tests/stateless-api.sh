#!/usr/bin/env bash
# Linux 隔离验收。先 cargo build --locked，需要 root、PostgreSQL、Redis、jq 和 util-linux。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
mkdir -p .cache
lab=$(mktemp -d "$PWD/.cache/stateless.XXXXXXXX")
trap 'rm -rf -- "$lab"' EXIT
install -m 755 target/debug/opensandbox "$lab/opensandbox"
# 仅在私有挂载、网络和 PID 空间操作。清空继承环境，确保不会连上部署中的数据库或服务。
unshare --mount --net --pid --fork --kill-child --mount-proc --propagation private \
  env -i PATH="$(pg_config --bindir):/usr/bin:/usr/sbin:/bin" HOME=/tmp \
  bash -seu -- "$lab" <<'LAB'
set -o pipefail
ip link set lo up
mount --bind "$1" /tmp
cd /tmp
chmod 711 .
# 某些测试容器缺少 null 字符设备。initdb 的重定向只能写入私有挂载，不能接触宿主普通文件。
if [[ ! -c /dev/null ]]; then
  mknod -m 666 sink c 1 3
  mount --bind /tmp/sink /dev/null
fi
install -d -m 700 -o 65534 -g 65534 pg redis
unprivileged=(setpriv --reuid=65534 --regid=65534 --clear-groups)
"${unprivileged[@]}" initdb -D pg -U migrator -E UTF8 --no-locale --no-sync --auth=trust >init.log
"${unprivileged[@]}" postgres -D pg -p 15432 -k /tmp/pg -h 127.0.0.1 -F >postgres.log 2>&1 &
"${unprivileged[@]}" redis-server --bind 127.0.0.1 --port 16379 --dir /tmp/redis --save '' >redis.log 2>&1 &
db=(psql -Xqw -h 127.0.0.1 -p 15432 -U migrator -d postgres -v ON_ERROR_STOP=1)
for n in {1..80}; do
  if "${db[@]}" -c 'SELECT 1' >ping.log 2>&1 && redis-cli -p 16379 ping | grep -q PONG; then break; fi
  sleep .1
done

# 模拟 Kubernetes Secret 的原子切换链接，两个 URL 均来自文件，无 pg-user、redis-token。
install -d -m 755 config/..version keys app
ln -s ..version config/..data
for name in session.key worker.key demo.key other.key; do
  openssl rand -hex 32 >"config/..version/$name"
  ln -s "../config/$name" "keys/$name"
done
for name in session.key worker.key demo.key other.key database-url redis-url; do
  ln -s "..data/$name" "config/$name"
done
printf 'postgres://migrator@127.0.0.1:15432/postgres' >config/database-url
printf 'redis://127.0.0.1:16379/0' >config/redis-url
chmod 400 config/..version/*
install -d -m 700 classic
export OPENSANDBOX_STATE=/tmp/classic OPENSANDBOX_CONFIG_DIR=/tmp/config OPENSANDBOX_TLS_PORT=0
request() { curl --noproxy '*' -fsS --max-time 4 "$@"; }
wait_ready() {
  for n in {1..80}; do
    if request "http://127.0.0.1:$1/healthz" >health.log 2>&1; then return; fi
    kill -0 "$2" || return 1
    sleep .1
  done
  return 1
}
# 单机启动仍走 Worker 同一套迁移并写入实例标记。
OPENSANDBOX_PORT=18101 ./opensandbox serve >classic.log 2>&1 &
classic_pid=$!
wait_ready 18101 "$classic_pid"
test -s classic/runs/opensandbox/api-18101.instance
if request http://127.0.0.2:18101/healthz >bind.log 2>&1; then exit 1; fi
kill "$classic_pid"
wait "$classic_pid"
"${db[@]}" <<'SQL'
CREATE ROLE api LOGIN;
GRANT USAGE ON SCHEMA opensandbox TO api;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA opensandbox TO api;
GRANT USAGE ON ALL SEQUENCES IN SCHEMA opensandbox TO api;
INSERT INTO opensandbox.nodes(id,port,instance,image,heartbeat,limits)
VALUES('node-local',19000,'test','test',extract(epoch FROM now()),'{}');
SQL
printf 'postgres://api@127.0.0.1:15432/postgres' >config/database-url
export OPENSANDBOX_STATELESS_API=1 OPENSANDBOX_STATE=/tmp/app/.state OPENSANDBOX_API_BIND=0.0.0.0
reject() {
  local status=0
  timeout 5 "$@" >reject.log 2>&1 || status=$?
  test "$status" = 1
}
reject ./opensandbox worker
reject ./opensandbox serve --systemd
reject ./opensandbox serve
export OPENSANDBOX_WORKER_ROUTES='{"node-local":"127.0.0.1"}'
reject env OPENSANDBOX_NAMESPACE=opensandbox_unmigrated ./opensandbox serve
reject env OPENSANDBOX_CONFIG_DIR=/tmp/keys ./opensandbox serve
reject env OPENSANDBOX_CONFIG_DIR=/tmp/keys OPENSANDBOX_DATABASE_URL=postgres://api@127.0.0.1:15432/postgres ./opensandbox serve
chmod 644 config/..version/worker.key
reject ./opensandbox serve
chgrp 65534 config/..version/*
chmod 440 config/..version/*
reject ./opensandbox serve
# 非 root、只读工作目录和只读配置，API 只有业务 DML 权限。
for dir in config keys app; do
  mount --bind "$dir" "$dir"
  mount -o remount,bind,ro "$dir"
done
start() {
  ( cd app; exec "${unprivileged[@]}" env OPENSANDBOX_PORT="$1" "${@:2}" ) >"api-$1.log" 2>&1 &
  pid=$!
  wait_ready "$1" "$pid"
}
start 18102 /tmp/opensandbox serve
first=$pid
start 18103 OPENSANDBOX_CONFIG_DIR=/tmp/keys OPENSANDBOX_DATABASE_URL=postgres://api@127.0.0.1:15432/postgres OPENSANDBOX_REDIS_URL=redis://127.0.0.1:16379/0 /tmp/opensandbox serve
one=http://127.0.0.2:18102
two=http://127.0.0.1:18103
request "$one/readyz" | jq -e '.status=="ready" and .workers==1'
printf 'x-api-key: %s\n' "$(cat config/demo.key)" >header
request -H @header -X POST "$one/ops/tickets" | jq -er '"x-opensandbox-ticket: "+.ticket' >ticket
request -H @ticket -X POST "$two/ops/login" | jq -er '"x-opensandbox-session: "+.session' >session
test "$(curl --noproxy '*' -sS --max-time 4 -H @ticket -X POST -w '%{http_code}' -o replay.log "$one/ops/login")" = 401
request -H @session "$one/console/me" | jq -e '.team=="demo"'
kill "$first"
wait "$first"
request -H @session "$two/console/me" | jq -e '.team=="demo"'
test ! -e app/.state
echo 'stateless-api: OK'
LAB
