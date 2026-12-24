#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
: "${COMPOSE_PROJECT_NAME:?请指定专用项目名}" "${OPENSANDBOX_IMAGE:?请指定 API 镜像}"
export HA_TOOL_IMAGE=${HA_TOOL_IMAGE:-$COMPOSE_PROJECT_NAME:patroni}
docker image inspect "$HA_TOOL_IMAGE" >/dev/null 2>&1 || docker build -t "$HA_TOOL_IMAGE" .
docker compose run --rm init
docker compose up -d pg1 pg2 pg3 proxy redis
# 三节点全部追平才初始化业务，避免首个事务在严格同步模式下没有候选副本。
docker compose exec -T pg1 sh -ec '
  export PGPORT=55433 PGPASSWORD=$(cat /keys/postgres) APP_PASSWORD=$(cat /keys/app)
  for i in $(seq 1 100); do
    [ "$(psql -h proxy -U postgres -Atc "select count(*) from pg_stat_replication where replay_lsn is not null" 2>/dev/null)" = 2 ] && break
    test "$i" -lt 100
    sleep 1
  done
  psql -h proxy -U postgres -v ON_ERROR_STOP=1
' <<'SQL'
\getenv app_secret APP_PASSWORD
SELECT 'CREATE ROLE opensandbox LOGIN PASSWORD ' || quote_literal(:'app_secret')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='opensandbox') \gexec
SELECT 'CREATE DATABASE opensandbox OWNER opensandbox'
WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname='opensandbox') \gexec
SQL
docker compose run --rm migrate
docker compose up -d api1 api2
for i in {1..60}; do
  if docker compose exec -T proxy sh -ec 'for target in api1:18789 api2:18789 localhost:8080; do curl -fs --max-time 3 "http://$target/controlz" >/dev/null; done'; then
    echo '两个 API 副本与统一入口已就绪'
    exit 0
  fi
  sleep 1
done
exit 1
