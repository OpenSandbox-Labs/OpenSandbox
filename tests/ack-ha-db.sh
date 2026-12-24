#!/usr/bin/env bash
# 由 ack-ha.sh 在新建的临时命名空间调用。数据库与 Redis 只供本次验证使用，数据随命名空间回收。
set -euo pipefail
umask 077
dir=${OPENSANDBOX_HA_SECRETS:?}
ns=${OPENSANDBOX_K8S_NAMESPACE:?}
[[ $ns = "opensandbox-ha-${OPENSANDBOX_HA_MARKER:?}" && $OPENSANDBOX_NAMESPACE =~ ^opensandbox_test_[a-f0-9]{12}$ ]] || exit 2
k(){ kubectl -n "$ns" "$@"; }
pg=$(awk '/image: postgres:/ {print $2}' compose.deps.yaml)
redis=$(awk '/image: redis:/ {print $2}' compose.deps.yaml)
[[ $pg =~ @sha256:[0-9a-f]{64}$ && $redis =~ @sha256:[0-9a-f]{64}$ ]] || exit 2
for key in demo.key other.key admin.key worker.key session.key alerts.key pg-user pg-root pg-api redis-token; do
  openssl rand -hex 32 >"$dir/$key"
done
printf 'postgres://opensandbox:%s@opensandbox-db:5432/opensandbox\n' "$(cat "$dir/pg-user")" >"$dir/database-url"
printf 'postgres://opensandbox_api:%s@opensandbox-db:5432/opensandbox\n' "$(cat "$dir/pg-api")" >"$dir/api-url"
printf 'redis://:%s@opensandbox-db:6379/0\n' "$(cat "$dir/redis-token")" >"$dir/redis-url"
printf 'bind 0.0.0.0\nrequirepass %s\nsave ""\nappendonly no\n' "$(cat "$dir/redis-token")" >"$dir/redis-conf"
k create secret generic opensandbox-db --from-file="$dir/pg-user" --from-file="$dir/pg-root" \
  --from-file="$dir/pg-api" --from-file="$dir/redis-conf"
common=()
for file in session.key worker.key redis-url; do common+=("--from-file=$dir/$file"); done
k create secret generic opensandbox-config "${common[@]}" --from-file="$dir/database-url"
k create secret generic opensandbox-api-config "${common[@]}" --from-file="database-url=$dir/api-url" \
  --from-file="$dir/demo.key" --from-file="$dir/other.key" --from-file="$dir/admin.key" --from-file="$dir/alerts.key"
# 迁移角色拥有独立 schema。API 无建表、管理角色及复制权限，后续迁移的新表继承相同授权。
cp deploy/init-pg.sh "$dir/init.sh"
printf 'export APP_SCHEMA=%s\n' "$OPENSANDBOX_NAMESPACE" >>"$dir/init.sh"
cat >>"$dir/init.sh" <<'INIT'
export APP_API="$(cat /run/secrets/pg-api)"
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
\getenv credential APP_API
\getenv schema APP_SCHEMA
CREATE ROLE opensandbox_api LOGIN PASSWORD :'credential' NOSUPERUSER NOCREATEDB NOCREATEROLE;
CREATE SCHEMA :"schema" AUTHORIZATION opensandbox;
GRANT USAGE ON SCHEMA :"schema" TO opensandbox_api;
ALTER DEFAULT PRIVILEGES FOR ROLE opensandbox IN SCHEMA :"schema" GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO opensandbox_api;
ALTER DEFAULT PRIVILEGES FOR ROLE opensandbox IN SCHEMA :"schema" GRANT USAGE, SELECT ON SEQUENCES TO opensandbox_api;
SQL
unset APP_API APP_SCHEMA
INIT
k create configmap opensandbox-db-init --from-file="$dir/init.sh"
k create -f - <<EOF
apiVersion: v1
kind: Service
metadata: {name: opensandbox-db}
spec:
  # 两个容器的就绪状态相互独立。一个依赖重启时仍允许访问另一个端口。
  publishNotReadyAddresses: true
  selector: {app: opensandbox-db}
  ports:
    - {name: pg, port: 5432}
    - {name: redis, port: 6379}
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: opensandbox-db}
spec:
  podSelector: {matchLabels: {app: opensandbox-db}}
  policyTypes: [Ingress]
  ingress:
    - from:
        - podSelector: {matchLabels: {app: opensandbox-worker}}
        - podSelector: {matchLabels: {app: opensandbox-api}}
      ports: [{protocol: TCP, port: 5432}, {protocol: TCP, port: 6379}]
---
apiVersion: v1
kind: Pod
metadata: {name: opensandbox-db, labels: {app: opensandbox-db}}
spec:
  automountServiceAccountToken: false
  enableServiceLinks: false
  restartPolicy: Always
  nodeSelector: {kubernetes.io/arch: amd64, opensandbox.io/runtime: gvisor}
  tolerations: [{key: opensandbox.io/runtime, operator: Equal, value: gvisor, effect: NoSchedule}]
  volumes:
    - {name: db-init, configMap: {name: opensandbox-db-init, defaultMode: 365}}
    - {name: db-password, secret: {secretName: opensandbox-db}}
    - {name: database, emptyDir: {}}
    - {name: probe, emptyDir: {}}
  containers:
    - name: postgres
      image: $pg
      command: ["/bin/sh", "-ec", "while test -e /probe/postgres; do sleep 1; done; exec docker-entrypoint.sh postgres"]
      env:
        - {name: POSTGRES_PASSWORD_FILE, value: /run/secrets/pg-root}
        - {name: POSTGRES_DB, value: opensandbox}
        - {name: POSTGRES_USER, value: postgres}
      volumeMounts:
        - {name: probe, mountPath: /probe}
        - {name: database, mountPath: /var/lib/postgresql/data}
        - {name: db-init, mountPath: /docker-entrypoint-initdb.d, readOnly: true}
        - {name: db-password, mountPath: /run/secrets, readOnly: true}
      readinessProbe:
        exec: {command: [pg_isready, -h, 127.0.0.1, -U, postgres, -d, opensandbox]}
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
k wait pod/opensandbox-db --for=condition=Ready --timeout=360s
k exec opensandbox-db -c postgres -- psql -U postgres -d opensandbox -tAc \
  "SELECT NOT has_schema_privilege('opensandbox_api','$OPENSANDBOX_NAMESPACE','CREATE') AND has_schema_privilege('opensandbox_api','$OPENSANDBOX_NAMESPACE','USAGE')" | grep -qx t
