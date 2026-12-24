#!/usr/bin/env bash
# 在已启动的独立 Compose 项目上验收，不输出一次性登录票据或数据库凭据。
set -euo pipefail
dc() { docker compose exec -T "$@" </dev/null; }
api=http://127.0.0.1:${OPENSANDBOX_PORT:-18789}
prom=http://127.0.0.1:${OPENSANDBOX_PROMETHEUS_PORT:-19090}
grafana=http://127.0.0.1:${OPENSANDBOX_GRAFANA_PORT:-13000}
artifact=$(dc api printenv OPENSANDBOX_ARTIFACT_ENDPOINT)
curl -fsS "$artifact/minio/health/ready"
[[ $(curl -sS -o /dev/null -w '%{http_code}' "$artifact/opensandbox/") == 403 ]]
curl -fsS "$api/controlz" | jq -e '.postgres=="up" and .redis=="up" and .workers>=0'
curl -fsS "$api/sandbox/instances" | grep -q '<!doctype html>'
dc api opensandbox admin | grep -q '/admin#login='
dc api opensandbox link | grep -q '/sandbox/instances#login='
dc pg psql -U postgres -d opensandbox -Atc 'show shared_buffers; show max_connections; show checkpoint_timeout' | diff -u <(printf '256MB\n100\n15min\n') -
dc redis sh -ec 'export REDISCLI_AUTH=$(head -1 /config/redis.conf | cut -d" " -f2)
test "$(redis-cli --raw config get maxmemory | tail -1)" = 268435456
test "$(redis-cli --raw config get maxmemory-policy | tail -1)" = noeviction
test "$(redis-cli --raw config get appendonly | tail -1)" = yes'
for i in {1..30}; do
  if curl -fsS "$prom/api/v1/targets" | jq -e '[.data.activeTargets[]|select(.health=="up")|.labels.job]|sort==["alertmanager","node","opensandbox","prometheus"]' >/dev/null &&
     curl -fsS "$grafana/api/health" | jq -e '.database=="ok"' >/dev/null; then break; fi
  ((i < 30)) || exit 1
  sleep 2
done
password=$(dc grafana cat /config/grafana.key)
for board in runtime tenants capacity; do
  printf 'user = "opensandbox-admin:%s"\n' "$password" | curl -fsS -K - "$grafana/api/dashboards/uid/opensandbox-$board" | jq -e '.dashboard.panels|length>0'
done
echo "Compose checks passed"
