#!/usr/bin/env bash
# 在全新的 MinIO 和临时数据库命名空间内验证计划与执行，绝不复用部署桶。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export COMPOSE_PROJECT_NAME=oscigc$(openssl rand -hex 6)
export OPENSANDBOX_STATE=$(mktemp -d "$PWD/.cache/gc.XXXXXXXX")
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_ARTIFACT_PORT=45293 OPENSANDBOX_PORT=45294 OPENSANDBOX_TLS_PORT=0
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:45293 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
unset OPENSANDBOX_DATABASE_URL OPENSANDBOX_GC_EXCLUSIVE OPENSANDBOX_CONFIG_DIR
bin=target/debug/opensandbox
export PGUSER=opensandbox PGHOST=127.0.0.1 PGDATABASE=opensandbox PGPORT=${OPENSANDBOX_PG_PORT:-15432}
export PGPASSWORD="$(cat .state/pg-user)"
cleanup() {
  psql -Xq -c "DROP SCHEMA IF EXISTS $OPENSANDBOX_NAMESPACE CASCADE" >/dev/null 2>&1 || true
  docker compose down -v --timeout 3
  rm -rf -- "$OPENSANDBOX_STATE"
}
trap cleanup EXIT
cp .state/{pg-user,redis-token,session.key,admin.key,demo.key,other.key,worker.key} "$OPENSANDBOX_STATE/"
docker compose up -d minio --wait --wait-timeout 90
if [[ ${1:-} == minio-data ]]; then
  export OPENSANDBOX_ARTIFACT_BUCKET=${OPENSANDBOX_NAMESPACE//_/-}
fi
docker compose run --rm -T --no-deps -e BUCKET="$OPENSANDBOX_ARTIFACT_BUCKET" init-artifacts
for k in artifact-access artifact-secret; do
  docker compose run --rm -T --no-deps --entrypoint cat init-artifacts "/keys/$k" > "$OPENSANDBOX_STATE/$k"
done
psql -Xq -v ON_ERROR_STOP=1 -c "CREATE SCHEMA $OPENSANDBOX_NAMESPACE; SET search_path TO $OPENSANDBOX_NAMESPACE" -f src/schema.sql
export OPENSANDBOX_DATABASE_URL="postgresql://opensandbox:$(cat .state/pg-user)@127.0.0.1:${OPENSANDBOX_PG_PORT:-15432}/opensandbox"
if [[ ${1:-} == minio-data ]]; then
  export OPENSANDBOX_INCREMENTAL=1 OPENSANDBOX_GC_EXCLUSIVE="$OPENSANDBOX_ARTIFACT_BUCKET/$OPENSANDBOX_NAMESPACE"
  psql -Xq -v ON_ERROR_STOP=1 <<SQL
SET search_path TO $OPENSANDBOX_NAMESPACE;
INSERT INTO accounts(id,login,title,limits,created) VALUES ('a','a','a','{}',0);
INSERT INTO teams(id,account,name,plan,created) VALUES ('t','a','t','test',0);
INSERT INTO objects(id,account,team,kind,name,data,created,updated) VALUES ('probe2','a','t','snapshot','live','{}',0,0);
SQL
  cargo test --locked --bin opensandbox minio_data -- --ignored --nocapture
  exit 0
fi
cargo test --locked --bin opensandbox gc_live_object -- --ignored
gc(){ "$bin" artifact gc "$@"; }
if gc; then exit 1; fi
export OPENSANDBOX_GC_EXCLUSIVE=opensandbox/$OPENSANDBOX_NAMESPACE
plan=$(gc | jq -er 'select(.applied==false and .count==0) | .plan')
if gc --apply invalid; then exit 1; fi
gc --apply "$plan" | jq -e '.applied and .count==0'
echo 'PASS MinIO listing, exclusive scope, plan mismatch and empty apply'
online=$(gc --online | jq -er 'select(.online and .count==0) | .plan')
if gc --online --apply "$plan"; then exit 1; fi
gc --online --apply "$online" | jq -e '.online and .applied and .count==0'
