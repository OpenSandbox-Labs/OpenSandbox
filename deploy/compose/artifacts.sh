#!/bin/sh
set -eu
# 管理员凭据只进入初始化进程和 MinIO。临时 mc 配置随容器内存释放。
export MC_CONFIG_DIR=/tmp/mc
mc alias set --api S3v4 --path on store "$ENDPOINT" opensandbox-root "$(cat /keys/root)" >/dev/null
mc mb --ignore-existing "store/$BUCKET" >/dev/null
mc anonymous set none "store/$BUCKET" >/dev/null
cat >/tmp/policy.json <<EOF
{"Version":"2012-10-17","Statement":[
  {"Effect":"Allow","Action":["s3:GetBucketLocation","s3:ListBucket"],"Resource":["arn:aws:s3:::$BUCKET"]},
  {"Effect":"Allow","Action":["s3:GetObject","s3:PutObject","s3:DeleteObject","s3:AbortMultipartUpload"],"Resource":["arn:aws:s3:::$BUCKET/*"]}
]}
EOF
access=$(cat /keys/artifact-access)
secret=$(cat /keys/artifact-secret)
mc admin policy create store artifacts /tmp/policy.json >/dev/null
mc admin user add store "$access" "$secret" >/dev/null
# 重建容器时保留已有绑定，避免重复绑定返回错误。
case "$(mc admin user info store "$access")" in
  *"PolicyName: artifacts"*) ;;
  *) mc admin policy attach store artifacts --user "$access" >/dev/null ;;
esac
mc alias set --api S3v4 --path on scoped "$ENDPOINT" "$access" "$secret" >/dev/null
mc ls "scoped/$BUCKET/" >/dev/null
