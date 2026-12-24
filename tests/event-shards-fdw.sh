#!/usr/bin/env bash
# 两个独立 PG 实例只接入一次性内部网络，不向宿主发布端口。
set -euo pipefail
cd "$(dirname "$0")/.."
net="event-shards-$(openssl rand -hex 5)"
cleanup() {
  docker rm -fv "$net-dst" "$net-src" >/dev/null 2>&1 || true

}

trap cleanup EXIT
for node in src dst; do
  # 两个数据库共享隔离回环，避免依赖主机网桥转发策略。
  network=none port=5432
  if [[ $node == dst ]]; then network=container:$net-src; port=5433; fi
  docker run -d --name "$net-$node" --network "$network" -e PGPORT="$port" \
    -e POSTGRES_HOST_AUTH_METHOD=trust "${PG_TEST_IMAGE:-postgres:16}" >/dev/null
  for i in {1..60}; do
    docker exec "$net-$node" pg_isready -h 127.0.0.1 -U postgres >/dev/null && break
    sleep 1
  done
done
pg() {
  local node=$1
  shift
  docker exec -i "$net-$node" psql -XqAt -U postgres -v ON_ERROR_STOP=1 -v ns=public -v bucket=16 -v server=event_pg2 "$@"
}
pg dst <deploy/shards/remote.sql
pg src <src/event_shards.sql
pg src <<'SQL'
CREATE EXTENSION postgres_fdw;
CREATE SERVER event_pg2 FOREIGN DATA WRAPPER postgres_fdw OPTIONS(host '127.0.0.1', port '5433', dbname 'postgres', connect_timeout '5');
CREATE USER MAPPING FOR CURRENT_USER SERVER event_pg2 OPTIONS(user 'postgres');
SQL
pg src <deploy/shards/attach.sql
pg src <src/event_shards.sql
pg src <tests/event_shards.sql
pg src <<'SQL'
INSERT INTO events(ts,team,sid,template,action,state,ms,rid) VALUES(1,'hot','s','t','create','ok',1,'r');
SELECT move_events('hot','start',16);
INSERT INTO events(ts,team,sid,template,action,state,ms,rid) VALUES(2,'hot','s','t','exec','ok',1,'r');
SELECT move_events('hot','copy');
SELECT move_events('hot','verify');
SELECT move_events('hot','switch');
INSERT INTO events(ts,team,sid,template,action,state,ms,rid) VALUES(3,'hot','s','t','stop','ok',1,'r');
SQL
[[ $(pg dst -c "SELECT count(*) FROM event_rows_16 WHERE team='hot'") == 3 ]]
pg src -c "SELECT move_events('hot','rollback')"
[[ $(pg dst -c 'SELECT count(*) FROM event_rows_16') == 0 ]]
[[ $(pg src -c "SELECT count(*) FROM events WHERE team='hot'") == 3 ]]
pg src <<'SQL'
SELECT move_events('hot','start',16);
SELECT move_events('hot','copy');
SELECT move_events('hot','switch');
SELECT move_events('hot','finish');
SQL
[[ $(pg dst -c 'SELECT count(*) FROM event_rows_16') == 3 ]]
[[ $(pg src -c "SELECT count(*) FROM event_rows WHERE team='hot' AND bucket<>16") == 0 ]]
echo 'PASS event migration across two PostgreSQL instances'
