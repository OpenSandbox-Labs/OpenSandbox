#!/usr/bin/env bash
# 只复用数据库和 Redis 的连接凭据，临时桶、运行目录和两轮验收空间均独立。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export COMPOSE_PROJECT_NAME=osciregistry$(openssl rand -hex 6)
# 只读挂载可能跨轮次复用，保留在临时凭据目录之外，避免退出时删除设备后端文件。
export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-$PWD/.cache/registry-distribution}
export OPENSANDBOX_DISTRIBUTION_MODE=local
OPENSANDBOX_STATE=$(mktemp -d "$PWD/.cache/registry.XXXXXXXX")
export OPENSANDBOX_XFS_ROOT=$OPENSANDBOX_STATE/xfs
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_STATE OPENSANDBOX_ARTIFACT_PORT=45295 OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:45295
export OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT="$OPENSANDBOX_ARTIFACT_ENDPOINT"
unset OPENSANDBOX_IMAGE_IMPORT
export OPENSANDBOX_REGISTRIES=docker.io,ghcr.io
unset OPENSANDBOX_CONFIG_DIR OPENSANDBOX_DATABASE_URL
cleanup() {
  local failed=0
  bash deploy/volumes.sh unmount || failed=1
  docker compose down -v --timeout 3 || failed=1
  (( failed == 0 )) || return 1
  rm -rf --one-file-system -- "$OPENSANDBOX_STATE"
}
trap cleanup EXIT
bash deploy/volumes.sh xfs
cp .state/{pg-user,redis-token,session.key,admin.key,demo.key,other.key,worker.key} "$OPENSANDBOX_STATE/"
docker compose up -d minio --wait --wait-timeout 90
docker compose run --rm -T --no-deps -e BUCKET="$OPENSANDBOX_ARTIFACT_BUCKET" init-artifacts
for key in artifact-access artifact-secret; do
  docker compose run --rm -T --no-deps --entrypoint cat init-artifacts "/keys/$key" > "$OPENSANDBOX_STATE/$key"
done
# 压力迁移共享同一临时桶，但不要求开放外部镜像仓库导入。
if [[ ${1:-} == pressure || ${1:-} == pressure-live ]]; then
  bash tests/worker-takeover.sh "$1"
  exit
fi
if [[ ${1:-} == lazy-sdk || ${LAZY_SDK_TEST:-0} =~ ^(1|s3)$ ]]; then
  # 先在单机上测试默认行为，再用同机第二个进程模拟空盘接入。两轮都不配置 P2P。
  (unset OPENSANDBOX_DISTRIBUTION_MODE OPENSANDBOX_DRAGONFLY_PROXY; bash tests/accept.sh lazy-sdk)
  # 第二轮只允许接入节点占用本机按需端口，发布机显式 local。
  bash tests/accept.sh lazy-sdk
  if [[ ${1:-} == lazy-sdk ]]; then exit; fi
fi
bash tests/accept.sh image-cache
bash tests/accept.sh registry-policy
bash tests/accept.sh registry-sdk
# 核对临时桶内的私有签名视图，整套导入不能再上传 OCI 副本。
scope=$(printf %s demo | sha256sum | cut -d' ' -f1)
docker compose run --rm -T --no-deps --entrypoint sh init-artifacts -ec '
  export MC_CONFIG_DIR=/tmp/mc
  mc alias set --api S3v4 --path on scoped "$ENDPOINT" "$(cat /keys/artifact-access)" "$(cat /keys/artifact-secret)" >/dev/null
  mc ls --recursive --json "scoped/$BUCKET/"
' | jq -es --arg prefix "distribution/v2/$scope/manifests/" '
  map(.key) | any(startswith($prefix)) and all(startswith("oci/") | not)
'
echo 'PASS MinIO 私有签名清单已发布且无 OCI 副本'
