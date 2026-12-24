#!/usr/bin/env bash
# 一个独立网络命名空间里的六个进程，全部只监听容器回环。模拟主进程退出，不模拟宿主断电。
set -euo pipefail
image=${REDIS_TEST_IMAGE:-redis:7-alpine@sha256:6ab0b6e7381779332f97b8ca76193e45b0756f38d4c0dcda72dbb3c32061ab99}
name=os-sentinel-$(openssl rand -hex 8)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
docker run --rm -i --name "$name" --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges --user redis --tmpfs /data:rw,noexec,nosuid,mode=1777 \
  --memory 256m --pids-limit 128 --entrypoint sh "$image" -eu <<'SH'
cd /data
r(){ redis-cli --raw -h 127.0.0.1 -p "$@"; }
for port in 6379 6380 6381; do
  mkdir "$port"
  set --
  if [ "$port" != 6379 ]; then set -- --replicaof 127.0.0.1 6379; fi
  redis-server --port "$port" --bind 127.0.0.1 --dir "/data/$port" --save '' \
    --repl-diskless-sync-delay 0 --logfile "/data/$port/server.log" "$@" &
  if [ "$port" = 6379 ]; then master_pid=$!; fi
done
for port in 26379 26380 26381; do
  cat >"$port.conf" <<CFG
bind 127.0.0.1
port $port
dir /data
logfile /data/$port.log
sentinel monitor sandbox 127.0.0.1 6379 2
sentinel down-after-milliseconds sandbox 1500
sentinel failover-timeout sandbox 10000
sentinel parallel-syncs sandbox 1
CFG
  redis-server "/data/$port.conf" --sentinel &
done
# 每次重连从三个 Sentinel 读取地址，至少两个同意且目标已晋升才允许写入。
discover(){
  votes=$(for s in 26379 26380 26381; do
    r "$s" SENTINEL get-master-addr-by-name sandbox 2>/dev/null | sed -n '2p'
  done | sort | uniq -c | awk '$1>=2 {print $2}')
  case "$votes" in 6379|6380|6381) ;; *) return 1 ;; esac
  [ "$(r "$votes" ROLE 2>/dev/null | head -1)" = master ] || return 1
  echo "$votes"
}
for i in $(seq 1 60); do
  if [ "$(discover)" = 6379 ] &&
    r 6379 INFO replication | grep -q 'connected_slaves:2' &&
    r 26379 SENTINEL ckquorum sandbox | grep -q '^OK 3 ' &&
    [ "$(r 26379 SENTINEL replicas sandbox | grep -c '^name$')" = 2 ]; then break; fi
  [ "$i" -lt 60 ]; sleep 1
done
# WAIT 必须与 SET 复用同一条 TCP 连接，避免误读其他客户端的复制进度。
write(){
  result=$(printf 'SET %s %s\nWAIT %s 5000\n' "$2" "$3" "$4" | r "$1")
  [ "$result" = "$(printf 'OK\n%s' "$4")" ]
}
write 6379 prior committed 2
echo 'PASS 主库写入，两台副本确认，三个 Sentinel 达成法定人数'
start=$(date +%s)
kill -KILL "$master_pid"
wait "$master_pid" 2>/dev/null || true
if r 6379 PING >/dev/null 2>&1; then exit 1; fi
for i in $(seq 1 60); do
  if new=$(discover) && [ "$new" != 6379 ]; then break; fi
  [ "$i" -lt 60 ]; sleep 1
done
echo "PASS 原连接地址不可用，Sentinel 多数确认 6379 -> $new，耗时 $(($(date +%s)-start)) 秒"
[ "$(r "$new" GET prior)" = committed ]
for i in $(seq 1 30); do
  if r "$new" INFO replication | grep -q 'connected_slaves:1'; then break; fi
  [ "$i" -lt 30 ]; sleep 1
done
write "$new" after restored 1
[ "$(r "$(discover)" GET after)" = restored ]
if [ "$new" = 6380 ]; then replica=6381; else replica=6380; fi
[ "$(r "$replica" GET after)" = restored ]
echo 'PASS 重发现并重连新主，旧数据保留，新写入及剩余副本回读一致'
SH
