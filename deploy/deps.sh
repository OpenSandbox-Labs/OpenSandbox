#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
state="$OPENSANDBOX_STATE"
mkdir -p "$state"
[[ "$(stat -c '%a %u' "$state")" = "700 $EUID" ]] || { echo "状态目录必须归当前用户所有且权限为 0700" >&2; exit 1; }
exec 9>"$state/deps.lock"
flock 9
if [[ ! -e "$state/project" ]]; then
  printf 'opensandbox-%s\n' "$(openssl rand -hex 5)" > "$state/project"
fi
compose=(docker compose -p "$(cat "$state/project")" -f "$PWD/compose.deps.yaml")
if [[ "${1:-up}" = up ]]; then
  for secret in pg-root pg-user redis-token worker.key admin.key session.key demo.key other.key; do
    if [[ ! -s "$state/$secret" ]]; then
      openssl rand -hex 32 > "$state/$secret"
    fi
  done
  # Docker 以非 root UID 读取挂载文件。宿主父目录 0700，任何本机其他用户无法遍历。
  printf 'requirepass %s\nmaxmemory 128mb\nmaxmemory-policy noeviction\nsave ""\nappendonly no\n' "$(cat "$state/redis-token")" > "$state/redis.conf"
  # 全新主机可能以 077 掩码解包，挂载给 postgres 的初始化脚本需可读并由 entrypoint 引入。
  chmod 0644 deploy/init-pg.sh
  chmod 0444 "$state/pg-root" "$state/pg-user" "$state/redis.conf"
  "${compose[@]}" up -d --wait --wait-timeout 90
elif [[ "$1" = stop ]]; then
  "${compose[@]}" stop
else
  "${compose[@]}" ps
fi
