#!/bin/sh
set -eu
umask 077
key() {
  if [ ! -s "$1" ]; then
    test ! -e /state/initialized
    od -An -N32 -tx1 /dev/urandom | tr -d ' \n' >"$1"
  fi
}
for name in session.key worker.key demo.key other.key admin.key alerts.key; do key "/state/$name"; done
for name in postgres replication app redis; do key "/keys/$name"; done
printf 'postgres://opensandbox:%s@proxy:55433/opensandbox?sslmode=disable' "$(cat /keys/app)" >/state/database-url
printf 'redis://:%s@redis:56379/0' "$(cat /keys/redis)" >/state/redis-url
printf 'port 56379\nrequirepass %s\nappendonly yes\n' "$(cat /keys/redis)" >/config/redis.conf
chmod 444 /config/redis.conf
touch /state/initialized
chmod 700 /keys /state
chown -R postgres /keys
chown -R 10001:10001 /state
