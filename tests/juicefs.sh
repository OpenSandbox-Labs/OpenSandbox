#!/usr/bin/env bash
# Linux root，参数为 cargo test --no-run 生成的 opensandbox 测试二进制。
set -euo pipefail
umask 077
repo=$(cd "$(dirname "$0")/.." && pwd)
bin=$(realpath "${1:?需要测试二进制}")
cd "$repo"
if [[ ${2:-} != --isolated ]]; then
  export OPENSANDBOX_DISTRIBUTION_DIR="${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:-$PWD/.state}/distribution}"
  image=$(<.cache/image)
  OPENSANDBOX_DISTRIBUTION_MODE=local target/debug/opensandbox distribution mount public "$image" >/dev/null
  exec unshare --mount --propagation private bash tests/juicefs.sh "$bin" --isolated "$image"
fi
# 配额通过与部署相同的 PostgreSQL 元数据接口设置。只格式化本次启动的临时库，文件对象存储也在独立目录。
docker_local=(docker --host unix:///var/run/docker.sock)
pg_image=$("${docker_local[@]}" compose -f compose.deps.yaml config --format json | jq -er '.services.pg.image')
work=$(mktemp -d /tmp/opensandbox-juice.XXXXXXXX)
cd "$work"
export OPENSANDBOX_STATE=$work/state OPENSANDBOX_JUICEFS_ROOT=$work/jfs
export OPENSANDBOX_XFS_ROOT=$work/state/xfs OPENSANDBOX_XFS_SIZE_GIB=1
export OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
unset JFS_READBACK META_PASSWORD OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_RECOVERY_KEY_FILE OPENSANDBOX_CONFIG_DIR
cleanup() {
  local failed=0
  if mountpoint -q jfs; then umount jfs || failed=1; fi
  if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi
  if [[ -n ${pg:-} ]]; then "${docker_local[@]}" rm -fv "$pg" >/dev/null || failed=1; fi
  bash "$repo/deploy/volumes.sh" unmount || failed=1
  (( failed == 0 )) || return 1
  rm -rf --one-file-system -- "$work"
}
trap cleanup EXIT
mkdir state jfs objects .cache
printf %s "$3" >.cache/image
bash "$repo/deploy/volumes.sh" xfs
export META_PASSWORD_FILE=$work/state/juicefs-pg
# 与 Compose 共用初始化脚本，JuiceFS 只拿专用数据库的普通账号。
mkdir -m 755 secrets
for name in pg-root pg-user juicefs-pg; do openssl rand -hex 32 | tr -d '\n' >"secrets/$name"; done
chmod 444 secrets/*
install -m 0600 secrets/juicefs-pg "$META_PASSWORD_FILE"
install -m 0644 "$repo/deploy/init-pg.sh" init-pg.sh
pg=$("${docker_local[@]}" run --pull=never -d -p 127.0.0.1::5432 \
  -e POSTGRES_DB=opensandbox -e POSTGRES_PASSWORD_FILE=/run/secrets/pg-root \
  -v "$work/secrets:/run/secrets:ro" -v "$work/init-pg.sh:/docker-entrypoint-initdb.d/opensandbox.sh:ro" "$pg_image")
addr=$("${docker_local[@]}" port "$pg" 5432/tcp)
[[ $addr =~ ^127\.0\.0\.1:([0-9]+)$ ]]
export OPENSANDBOX_PG_PORT=${BASH_REMATCH[1]}
ready() { "${docker_local[@]}" exec "$pg" pg_isready -q -h 127.0.0.1 -U postgres -d postgres; }
for _ in {1..120}; do ready && break; sleep .25; done
ready
"${docker_local[@]}" exec -e PGHOST=127.0.0.1 -e PGUSER=postgres -e PGDATABASE=postgres \
  "$pg" sh /docker-entrypoint-initdb.d/opensandbox.sh juicefs
meta="postgres://juicefs@127.0.0.1:$OPENSANDBOX_PG_PORT/juicefs?sslmode=disable"
juicefs=/usr/local/bin/juicefs
"$juicefs" --no-agent format --storage file --bucket "$work/objects" "$meta" osprobe
probe() {
  "$bin" --ignored --exact "$1" | tee result
  grep -q 'test result: ok. 1 passed;' result
}
for phase in write read; do
  export OPENSANDBOX_NODE=node-$phase
  "$juicefs" --no-agent mount --no-usage-report --no-syslog --heartbeat=1s --metrics 127.0.0.1:0 \
    --cache-dir "$work/cache-$phase" "$meta" "$work/jfs" >"$phase.log" 2>&1 &
  pid=$!
  for _ in {1..150}; do mountpoint -q jfs && break; sleep .1; done
  findmnt -n --mountpoint "$work/jfs" -t fuse.juicefs >/dev/null
  if [[ $phase == write ]]; then probe disk::juice::tests::real_juice_quota; fi
  probe engine_tests::juicefs::juicefs_cow
  umount jfs
  wait "$pid"
  unset pid
  export JFS_READBACK=1
done
# 排除普通复制或硬链接，检查共享物理区段和覆盖后的源内容。
src=$OPENSANDBOX_XFS_ROOT/source/work.enc
clone=$OPENSANDBOX_XFS_ROOT/clone/work.enc
test "$(stat -c %i "$src")" != "$(stat -c %i "$clone")"
filefrag -v "$clone" | tee extents
grep -q shared extents
cp --reflink=never "$src" original
printf changed | dd of="$clone" conv=notrunc status=none
cmp original "$src"
echo 'PASS JuiceFS remount, directory quota, authenticated reflink restore and independent writes'
