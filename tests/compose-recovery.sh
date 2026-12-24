#!/usr/bin/env bash
# 仅允许在独立 CI 项目中重建容器，并用真实告警验证重建前后的存储。
set -euo pipefail
[[ ${COMPOSE_PROJECT_NAME:-} == osci* ]] || exit 2
redis() {
  docker compose exec -T redis sh -ec 'export REDISCLI_AUTH=$(head -1 /config/redis.conf | cut -d" " -f2)
    exec redis-cli --raw "$@"' sh "$@" </dev/null
}
incidents() {
  docker compose exec -T pg psql -U postgres -d opensandbox -Atc \
    "SELECT count(*) FROM opensandbox.incidents WHERE reason LIKE 'prom:OpenSandboxDeliveryTest:%' AND resolved_at IS $1 NULL" </dev/null
}
resolved=$(incidents NOT)
redis SET opensandbox:alert-test 1 EX 80
for i in {1..30}; do
  if (( $(incidents '') > 0 )); then break; fi
  (( i < 30 )) || exit 1
  sleep 2
done
redis DEL opensandbox:alert-test
for i in {1..30}; do
  if (( $(incidents NOT) > resolved )); then break; fi
  (( i < 30 )) || exit 1
  sleep 2
done
marker=$(openssl rand -hex 12)
redis SET "ci:$marker" present EX 300
docker compose down
docker compose up -d --wait --wait-timeout 180
[[ $(redis GET "ci:$marker") == present ]]
(( $(incidents NOT) > resolved ))
bash tests/compose.sh
