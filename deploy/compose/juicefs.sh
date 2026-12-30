#!/bin/sh
set -eu
umask 077
export META_PASSWORD_FILE=/juicefs/juicefs-pg
meta="postgres://juicefs@127.0.0.1:$PGPORT/juicefs?sslmode=disable"
# 首次格式化中断后用 --no-update 续跑。已成功的卷只读检查，不因元数据丢失而新建空卷。
if [ ! -e /juicefs/formatted ]; then
  export ACCESS_KEY="$(cat /juicefs/juicefs-access)" SECRET_KEY="$(cat /juicefs/juicefs-secret)"
  # 格式化日志含桶的访问标识，不写入容器日志。
  juicefs format --no-update --storage minio --bucket "$BUCKET_URL" "$meta" opensandbox >/dev/null 2>&1 ||
    { echo 'JuiceFS format failed. Check the PostgreSQL role and MinIO bucket.' >&2; exit 1; }
  unset ACCESS_KEY SECRET_KEY
fi
status=$(juicefs status "$meta")
# 旧卷把对象地址保存在元数据中，修改端口后不能假装初始化成功。
printf '%s\n' "$status" | grep -Fq "\"$BUCKET_URL\"" || { echo 'Unexpected JuiceFS bucket URL. Restore the original MinIO port.' >&2; exit 1; }
printf '%s\n' "$status" | grep -Eq '"Name":[[:space:]]*"opensandbox"' || exit 1
touch /juicefs/formatted
