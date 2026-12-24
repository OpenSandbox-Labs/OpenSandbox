#!/usr/bin/env bash
# 从本机专属 Compose 的 relay 库备份单个 schema。只向新库还原，不切流、不覆盖原库。
set -euo pipefail
umask 077
[[ $# == 2 && ($1 == backup || $1 == restore) ]] || { echo '用法: postgres.sh backup|restore 归档目录' >&2; exit 2; }
archive=$(realpath -m "$2")
cd "$(dirname "$0")/../.."
[[ -z ${RELAY_DATABASE_URL:-} ]] || { echo '此工具仅支持 Compose 默认源库 relay。' >&2; exit 2; }
source deploy/recovery/compose.sh
ns=${RELAY_NAMESPACE:-relay}
# 部署项目只处理正式命名空间，临时项目必须和演练随机后缀成对，不能读其他测试组。
if [[ $project == relay-dr-* ]]; then
  [[ $ns == "relay_test_${project#relay-dr-}" ]]
else
  [[ $ns == relay ]]
fi
pg=$(owned_service pg)
db() { daemon exec -i "$pg" "$@"; }
fingerprint=$(sha256sum < "$RELAY_STATE/session.key" | cut -d' ' -f1)

if [[ $1 == backup ]]; then
  mkdir -m 700 "$archive"
  cd "$archive"
  date -u +%FT%T.%3NZ > started.utc
  printf '%s\n' "$ns" > namespace
  printf '%s\n' "$fingerprint" > session.sha256
  db pg_dump -U relay -d relay --schema="$ns" --no-owner --no-acl -Fc > postgres.dump
  date -u +%FT%T.%3NZ > finished.utc
  sha256sum postgres.dump namespace session.sha256 started.utc finished.utc > SHA256SUMS
  echo "完成 $ns 备份，数据点位于 $(<started.utc) 至 $(<finished.utc) 之间"
else
  [[ $(stat -c '%a %u' "$archive") == "700 $EUID" ]]
  cd "$archive"
  # 校验固定文件集，不让清单扩大读取范围。仅接受从受信存储取回的归档。
  sha256sum postgres.dump namespace session.sha256 started.utc finished.utc | cmp -s - SHA256SUMS || {
    echo '归档校验未通过，未执行还原。' >&2; exit 1; }
  [[ $(<namespace) == "$ns" && $(<session.sha256) == "$fingerprint" ]] || {
    echo '命名空间或 session.key 与备份不符，未执行还原。' >&2; exit 1; }
  target=relay_restore_$(openssl rand -hex 8)
  db createdb -U postgres -O relay -T template0 "$target"
  echo "正在独立库 $target 还原 $ns" >&2
  db pg_restore -U relay -d "$target" --single-transaction --no-owner --no-acl < postgres.dump
  # 备份可能包含过期节点心跳，恢复后必须由真正持有租约的 Worker 重新注册。
  db psql -Xq -U relay -d "$target" -v ON_ERROR_STOP=1 -c "UPDATE $ns.nodes SET heartbeat=0"
  echo "$target"
fi
