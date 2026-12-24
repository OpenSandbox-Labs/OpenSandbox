#!/usr/bin/env bash
# 永远使用新项目。只停止本脚本创建的容器，不访问宿主数据库、不发布端口。
set -euo pipefail
cd "$(dirname "$0")/../deploy/ha"
export COMPOSE_PROJECT_NAME=osha$(openssl rand -hex 6)
export HA_TOOL_IMAGE=${HA_TOOL_IMAGE:-$COMPOSE_PROJECT_NAME:patroni}
: "${OPENSANDBOX_IMAGE:?请指定本次构建的 API 镜像}"
cleanup(){
  docker compose down -v --timeout 3
  if [[ $HA_TOOL_IMAGE == "$COMPOSE_PROJECT_NAME:patroni" ]]; then docker image rm "$HA_TOOL_IMAGE"; fi
}
trap cleanup EXIT
bash up.sh
get(){ docker compose exec -T proxy curl --max-time 3 -fs "http://$1/controlz"; }
primary(){
  docker compose exec -T proxy sh -ec '
    for node in pg1 pg2 pg3; do
      if curl -fs --max-time 2 "http://$node:8008/primary" >/dev/null; then echo "$node"; fi
    done'
}
sql(){
  docker compose exec -T api2 sh -ec 'cat /state/database-url' |
    docker compose exec -T proxy sh -ec '
      url=$(cat)
      export PGPASSWORD=${url#postgres://opensandbox:}
      export PGPASSWORD=${PGPASSWORD%%@*} PGCONNECT_TIMEOUT=3
      exec psql -h proxy -p 55433 -U opensandbox -d opensandbox -At -v ON_ERROR_STOP=1 -c "$1"' sh "$1"
}
first=$(get api1:18789)
second=$(get api2:18789)
[[ $first != "$second" ]]
for i in {1..6}; do get localhost:8080; done > /dev/null
sql "CREATE TABLE public.ha_probe(id int primary key); INSERT INTO public.ha_probe VALUES (1)"
docker compose stop -t 3 api1
start=$SECONDS
success=0
for i in {1..30}; do
  if [[ $(get localhost:8080) == "$second" ]]; then
    success=$((success+1))
    if (( success == 4 )); then break; fi
  else
    success=0
    sleep 1
  fi
done
[[ $success == 4 ]]
echo "摘除故障副本后连续验证耗时 $((SECONDS-start)) 秒"
echo 'PASS 停止 API 1 后统一入口连续四次命中 API 2'
old=$(primary)
[[ $old =~ ^pg[123]$ ]]
start=$SECONDS
docker compose kill -s SIGKILL "$old"
for i in {1..90}; do
  new=$(primary)
  if [[ $new =~ ^pg[123]$ && $new != "$old" ]] && [[ $(get localhost:8080) == "$second" ]]; then
    [[ $(sql 'SELECT id FROM public.ha_probe') == 1 ]]
    sql 'INSERT INTO public.ha_probe VALUES (2)'
    [[ $(sql 'SELECT count(*) FROM public.ha_probe') == 2 ]]
    echo "PASS 主库 $old 被强制终止，$new 自动晋升，原提交仍在，新写入与 API 可用，耗时 $((SECONDS-start)) 秒"
    exit 0
  fi
  sleep 1
done
exit 1
