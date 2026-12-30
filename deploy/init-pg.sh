#!/bin/sh
# 初始化时只授予当前数据库的对象管理权，运行期不使用超级用户。
set -eu
if [ "${1:-}" = juicefs ]; then
  # 已有角色不重置密码，已有库不重建。普通客户端仅能在专用库的 public schema 建表。
  export PGPASSWORD="$(cat /run/secrets/pg-root)" JFS_PASSWORD="$(cat /run/secrets/juicefs-pg)"
  psql -X -v ON_ERROR_STOP=1 <<'SQL'
\getenv jfs_secret JFS_PASSWORD
SELECT pg_advisory_lock(18439201);
SELECT NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='juicefs') AS create_role \gset
\if :create_role
CREATE ROLE juicefs LOGIN PASSWORD :'jfs_secret' NOSUPERUSER NOCREATEDB NOCREATEROLE;
\endif
SELECT 'CREATE DATABASE juicefs' WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname='juicefs') \gexec
REVOKE ALL ON DATABASE juicefs FROM PUBLIC;
GRANT CONNECT ON DATABASE juicefs TO juicefs;
REVOKE CONNECT ON DATABASE opensandbox FROM PUBLIC;
GRANT CONNECT ON DATABASE opensandbox TO opensandbox;
\connect juicefs
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE, CREATE ON SCHEMA public TO juicefs;
SQL
  exit 0
fi
export APP_PASSWORD="$(cat /run/secrets/pg-user)"
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
\getenv app_secret APP_PASSWORD
CREATE ROLE opensandbox LOGIN PASSWORD :'app_secret' NOSUPERUSER NOCREATEDB NOCREATEROLE;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT CONNECT, CREATE ON DATABASE opensandbox TO opensandbox;
GRANT USAGE, CREATE ON SCHEMA public TO opensandbox;
SQL
unset APP_PASSWORD
