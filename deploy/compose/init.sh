#!/bin/sh
set -eu
umask 077
# 只在首次启动时生成，已有部署丢失密钥时停止，避免新旧数据无法关联。
key() {
  if [ ! -s "$1" ]; then
    [ ! -e /state/initialized ] || { echo "Restore missing $1 from backup" >&2; exit 1; }
    od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > "$1"
    test "$(wc -c < "$1")" -eq 64
  fi
}
for name in pg-user redis-token session.key worker.key admin.key demo.key other.key alerts.key; do
  key "/state/$name"
done
# 旧版本首次升级时允许新增对象存储，后续丢失凭据必须从备份恢复。
if [ ! -e /state/artifacts-initialized ]; then
  od -An -N10 -tx1 /dev/urandom | tr -d ' \n' > /state/artifact-access
  for file in /state/artifact-secret /keys/root; do
    od -An -N20 -tx1 /dev/urandom | tr -d ' \n' > "$file"
  done
  touch /state/artifacts-initialized
fi
test -s /keys/root
test -s /state/artifact-access
test -s /state/artifact-secret
cp /state/artifact-access /state/artifact-secret /keys/
# 升级旧实例时单独生成一套凭据，API 与 exporter 的 state 卷不接触共享盘密码。
for entry in juicefs-pg:32 juicefs-access:10 juicefs-secret:20; do
  file=/juicefs/${entry%:*}
  bytes=${entry#*:}
  if [ ! -s "$file" ]; then
    [ ! -e /state/juicefs-initialized ] && [ ! -e /juicefs/formatted ] || { echo "Restore missing $file from backup" >&2; exit 1; }
    od -An -N"$bytes" -tx1 /dev/urandom | tr -d ' \n' > "$file"
  fi
  test "$(wc -c < "$file")" -eq "$((bytes * 2))"
done
cp /juicefs/juicefs-access /juicefs/juicefs-secret /keys/
touch /state/juicefs-initialized
key /pg/pg-root
key /grafana/grafana.key
key /grafana/grafana.secret
cp /state/pg-user /juicefs/juicefs-pg /pg/
cp /state/alerts.key /am/
cat > /redis/redis.conf <<CFG
requirepass $(cat /state/redis-token)
dir /data
maxmemory 256mb
maxmemory-policy noeviction
appendonly yes
appendfsync everysec
save ""
tcp-keepalive 60
CFG
chmod 444 /pg/* /redis/* /am/alerts.key
umask 022
mkdir -p /grafana/dashboards /grafana/provisioning/datasources /grafana/provisioning/dashboards
render() {
  sed -e "s/@AM@/$AM/g;s/@PROM@/$PROM/g;s/@EXPORTER@/$EXPORTER/g;s/@NODE@/$NODE/g;s/@PORT@/$API/g;s|@ROOT@||g" "/templates/$1.yml" > "$2/$1.yml"
}
render prometheus /prom
cp /templates/rules.yml /prom/
render alertmanager /am
render datasources /grafana/provisioning/datasources
render dashboards /grafana/provisioning/dashboards
for board in capacity runtime tenants; do cp "/templates/$board.json" /grafana/dashboards/; done
chown -R 472:0 /grafana
touch /state/initialized
chmod 700 /state
chown 10001:10001 /state /state/*
