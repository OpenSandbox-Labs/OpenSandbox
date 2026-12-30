#!/usr/bin/env bash
# 独立的 OpenSandbox 服务、IAM 用户和 S3 兼容对象存储。绝不读取云账号环境变量或复用已有对象桶。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
unset S3_PORT S3_BUCKET S3_ROOT S3_PASSWORD S3_ACCESS S3_SECRET S3_OTHER_ACCESS S3_OTHER_SECRET
export OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)"
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
bash deploy/volumes.sh xfs
base=${OPENSANDBOX_S3_TEST_BASE:-19867}
[[ "$base" =~ ^[1-5][0-9]{4}$ ]] || exit 2
export OPENSANDBOX_PORT=$base OPENSANDBOX_SECOND_PORT=$((base+1)) OPENSANDBOX_WORKER_PORT=$((base+3)) OPENSANDBOX_TLS_PORT=0
export OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
dir="$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
mkdir -p "$OPENSANDBOX_STATE/runs"
mkdir "$dir"
bin="$PWD/target/debug/opensandbox"
project="opensandbox-s3-${OPENSANDBOX_NAMESPACE#opensandbox_test_}"
replica(){ OPENSANDBOX_PORT="$OPENSANDBOX_SECOND_PORT" "$bin" "$@"; }
storage(){ docker compose --project-name "$project" --file tests/s3.compose.yaml --env-file "$dir/minio.env" "$@"; }
cleanup(){
  local ret=$?
  trap - EXIT
  replica api-down || ret=1
  "$bin" api-down || ret=1
  "$bin" worker-down || ret=1
  storage down --volumes --remove-orphans || ret=1
  rm -f "$dir/minio.env" "$dir/s3.json"
  "$bin" clean-test || ret=1
  exit "$ret"
}
# 密钥只写入本次测试的 0600 文件，不放入 OpenSandbox 子进程的环境。
bucket="opensandbox-$OPENSANDBOX_NAMESPACE"
bucket=${bucket//_/-}
ak="test$(openssl rand -hex 8)"
sk="$(openssl rand -hex 24)"
other_ak="test$(openssl rand -hex 8)"
other_sk="$(openssl rand -hex 24)"
cat >"$dir/minio.env" <<EOF
S3_BUCKET=$bucket
S3_ROOT=root$(openssl rand -hex 8)
S3_PASSWORD=$(openssl rand -hex 24)
S3_ACCESS=$ak
S3_SECRET=$sk
S3_OTHER_ACCESS=$other_ak
S3_OTHER_SECRET=$other_sk
EOF
trap cleanup EXIT
cat >"$dir/s3.json" <<EOF
{"port":$((base+2)),"region":"us-east-1","teams":{
"demo":{"bucket":"$bucket","prefix":"spaces/demo/","access":"readwrite","accessKey":"$ak","secretKey":"$sk"},
"other":{"bucket":"$bucket","prefix":"spaces/other/","access":"read","accessKey":"$other_ak","secretKey":"$other_sk"}
}}
EOF
storage up -d object
if ! storage run --rm --no-deps setup >/dev/null 2>&1; then
  echo "MinIO 初始化或权限检查失败" >&2
  exit 1
fi
OPENSANDBOX_S3_IP=$(docker inspect "$(storage ps -q object)" --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}')
export OPENSANDBOX_S3_IP
curl -fsS --noproxy '*' --max-time 3 "http://$OPENSANDBOX_S3_IP:9000/minio/health/live" >/dev/null
echo 'PASS MinIO 上游策略隔离工作区前缀，拒绝跨区读取与删除'
"$bin" worker-up
"$bin" api-up
replica api-up
node tests/s3.mjs
