#!/bin/sh
set -eu
# 管理员凭据只进入初始化进程和 MinIO。临时 mc 配置随容器内存释放。
export MC_CONFIG_DIR=/tmp/mc
mc alias set --api S3v4 --path on store "$ENDPOINT" opensandbox-root "$(cat /keys/root)" >/dev/null
configure_bucket() {
  policy=$1
  bucket=$2
  prefix=$3
  mc mb --ignore-existing "store/$bucket" >/dev/null
  mc anonymous set none "store/$bucket" >/dev/null
  cat >/tmp/policy.json <<EOF
{"Version":"2012-10-17","Statement":[
  {"Effect":"Allow","Action":["s3:GetBucketLocation","s3:ListBucket"],"Resource":["arn:aws:s3:::$bucket"]},
  {"Effect":"Allow","Action":["s3:GetObject","s3:PutObject","s3:DeleteObject","s3:AbortMultipartUpload"],"Resource":["arn:aws:s3:::$bucket/*"]}
]}
EOF
  access=$(cat "/keys/$prefix-access")
  secret=$(cat "/keys/$prefix-secret")
  mc admin policy create store "$policy" /tmp/policy.json >/dev/null
  mc admin user add store "$access" "$secret" >/dev/null
  # 重建容器时保留已有绑定，避免重复绑定返回错误。
  case "$(mc admin user info store "$access")" in
    *"PolicyName: $policy"*) ;;
    *) mc admin policy attach store "$policy" --user "$access" >/dev/null ;;
  esac
  mc alias set --api S3v4 --path on scoped "$ENDPOINT" "$access" "$secret" >/dev/null
  mc ls "scoped/$bucket/" >/dev/null
}
configure_bucket artifacts "$BUCKET" artifact
configure_bucket juicefs opensandbox-juicefs juicefs
