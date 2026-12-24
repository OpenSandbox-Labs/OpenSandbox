#!/usr/bin/env bash
# 由 ack-ha.sh 在新建的临时命名空间调用。数据库与 Redis 只供本次验证使用，数据随命名空间回收。
set -euo pipefail
umask 077
dir=${RELAY_HA_SECRETS:?}
ns=${RELAY_K8S_NAMESPACE:?}
[[ $ns = "relay-ha-${RELAY_HA_MARKER:?}" && $RELAY_NAMESPACE =~ ^relay_test_[a-f0-9]{12}$ ]] || exit 2
k(){ kubectl -n "$ns" "$@"; }
pg=$(awk '/image: postgres:/ {print $2}' compose.yaml)
redis=$(awk '/image: redis:/ {print $2}' compose.yaml)
[[ $pg =~ @sha256:[0-9a-f]{64}$ && $redis =~ @sha256:[0-9a-f]{64}$ ]] || exit 2
for key in demo.key other.key admin.key worker.key session.key alerts.key pg-user pg-root pg-api redis-token; do
  openssl rand -hex 32 >"$dir/$key"
done
printf 'postgres://relay:%s@relay-db:5432/relay\n' "$(cat "$dir/pg-user")" >"$dir/database-url"
printf 'postgres://relay_api:%s@relay-db:5432/relay\n' "$(cat "$dir/pg-api")" >"$dir/api-url"
printf 'redis://:%s@relay-db:6379/0\n' "$(cat "$dir/redis-token")" >"$dir/redis-url"
printf 'bind 0.0.0.0\nrequirepass %s\nsave ""\nappendonly no\n' "$(cat "$dir/redis-token")" >"$dir/redis-conf"
k create secret generic relay-db --from-file="$dir/pg-user" --from-file="$dir/pg-root" \
  --from-file="$dir/pg-api" --from-file="$dir/redis-conf"
common=()
for file in session.key worker.key redis-url; do common+=("--from-file=$dir/$file"); done
k create secret generic relay-config "${common[@]}" --from-file="$dir/database-url"
k create secret generic relay-api-config "${common[@]}" --from-file="database-url=$dir/api-url" \
  --from-file="$dir/demo.key" --from-file="$dir/other.key" --from-file="$dir/admin.key" --from-file="$dir/alerts.key"
# 迁移角色拥有独立 schema。API 无建表、管理角色及复制权限，后续迁移的新表继承相同授权。
cp deploy/init-pg.sh "$dir/init.sh"
printf 'export APP_SCHEMA=%s\n' "$RELAY_NAMESPACE" >>"$dir/init.sh"
cat >>"$dir/init.sh" <<'INIT'
export APP_API="$(cat /run/secrets/pg-api)"
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
\getenv credential APP_API
\getenv schema APP_SCHEMA
CREATE ROLE relay_api LOGIN PASSWORD :'credential' NOSUPERUSER NOCREATEDB NOCREATEROLE;
CREATE SCHEMA :"schema" AUTHORIZATION relay;
GRANT USAGE ON SCHEMA :"schema" TO relay_api;
ALTER DEFAULT PRIVILEGES FOR ROLE relay IN SCHEMA :"schema" GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO relay_api;
ALTER DEFAULT PRIVILEGES FOR ROLE relay IN SCHEMA :"schema" GRANT USAGE, SELECT ON SEQUENCES TO relay_api;
SQL
unset APP_API APP_SCHEMA
INIT
k create configmap relay-db-init --from-file="$dir/init.sh"
k create -f - <<EOF
apiVersion: v1
kind: Service
metadata: {name: relay-db}
spec:
  # 两个容器的就绪状态相互独立。一个依赖重启时仍允许访问另一个端口。
  publishNotReadyAddresses: true
  selector: {app: relay-db}
  ports:
    - {name: pg, port: 5432}
    - {name: redis, port: 6379}
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: relay-db}
spec:
  podSelector: {matchLabels: {app: relay-db}}
  policyTypes: [Ingress]
  ingress:
    - from:
        - podSelector: {matchLabels: {app: relay-worker}}
        - podSelector: {matchLabels: {app: relay-api}}
      ports: [{protocol: TCP, port: 5432}, {protocol: TCP, port: 6379}]
---
apiVersion: v1
kind: Pod
metadata: {name: relay-db, labels: {app: relay-db}}
spec:
  automountServiceAccountToken: false
  enableServiceLinks: false
  restartPolicy: Always
  nodeSelector: {kubernetes.io/arch: amd64, relay.io/runtime: gvisor}
  tolerations: [{key: relay.io/runtime, operator: Equal, value: gvisor, effect: NoSchedule}]
  volumes:
    - {name: db-init, configMap: {name: relay-db-init, defaultMode: 365}}
    - {name: db-password, secret: {secretName: relay-db}}
    - {name: database, emptyDir: {}}
    - {name: probe, emptyDir: {}}
  containers:
    - name: postgres
      image: $pg
      command: ["/bin/sh", "-ec", "while test -e /probe/postgres; do sleep 1; done; exec docker-entrypoint.sh postgres"]
      env:
        - {name: POSTGRES_PASSWORD_FILE, value: /run/secrets/pg-root}
        - {name: POSTGRES_DB, value: relay}
        - {name: POSTGRES_USER, value: postgres}
      volumeMounts:
        - {name: probe, mountPath: /probe}
        - {name: database, mountPath: /var/lib/postgresql/data}
        - {name: db-init, mountPath: /docker-entrypoint-initdb.d, readOnly: true}
        - {name: db-password, mountPath: /run/secrets, readOnly: true}
      readinessProbe:
        exec: {command: [pg_isready, -h, 127.0.0.1, -U, postgres, -d, relay]}
        periodSeconds: 2
      resources: {requests: {cpu: 150m, memory: 192Mi}, limits: {cpu: "1", memory: 768Mi}}
    - name: redis
      image: $redis
      command: ["/bin/sh", "-ec", "while test -e /probe/redis; do sleep 1; done; exec docker-entrypoint.sh redis-server /run/secrets/redis-conf"]
      volumeMounts:
        - {name: db-password, mountPath: /run/secrets, readOnly: true}
        - {name: probe, mountPath: /probe}
      readinessProbe: {tcpSocket: {port: 6379}, periodSeconds: 2}
      resources: {requests: {cpu: 50m, memory: 64Mi}, limits: {cpu: "1", memory: 256Mi}}
EOF
k wait pod/relay-db --for=condition=Ready --timeout=360s
k exec relay-db -c postgres -- psql -U postgres -d relay -tAc \
  "SELECT NOT has_schema_privilege('relay_api','$RELAY_NAMESPACE','CREATE') AND has_schema_privilege('relay_api','$RELAY_NAMESPACE','USAGE')" | grep -qx t
