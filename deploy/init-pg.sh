#!/bin/sh
# 初始化时只授予当前数据库的对象管理权，运行期不使用超级用户。
set -eu
export APP_PASSWORD="$(cat /run/secrets/pg-user)"
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
\getenv app_secret APP_PASSWORD
CREATE ROLE opensandbox LOGIN PASSWORD :'app_secret' NOSUPERUSER NOCREATEDB NOCREATEROLE;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT CONNECT, CREATE ON DATABASE opensandbox TO opensandbox;
GRANT USAGE, CREATE ON SCHEMA public TO opensandbox;
SQL
unset APP_PASSWORD
