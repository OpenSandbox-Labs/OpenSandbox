#!/bin/sh
set -eu
umask 077
# 由部署脚本生成的独立随机值只落在容器临时文件系统，不放进 Compose 环境。
cat >/tmp/patroni.yml <<YAML
scope: opensandbox
name: $HOSTNAME
restapi:
  listen: 0.0.0.0:8008
  connect_address: $HOSTNAME:8008
etcd3:
  hosts: dcs1:2379,dcs2:2379,dcs3:2379
bootstrap:
  dcs:
    ttl: 20
    loop_wait: 4
    retry_timeout: 5
    synchronous_mode: true
    synchronous_mode_strict: true
    postgresql:
      use_pg_rewind: true
  initdb:
    - encoding: UTF8
    - data-checksums
  pg_hba:
    - local all all trust
    - host replication replicator all scram-sha-256
    - host all all all scram-sha-256
postgresql:
  listen: 0.0.0.0:55433
  connect_address: $HOSTNAME:55433
  data_dir: /cluster/data
  bin_dir: /usr/lib/postgresql/15/bin
  authentication:
    superuser:
      username: postgres
      password: $(cat /keys/postgres)
    replication:
      username: replicator
      password: $(cat /keys/replication)
YAML
exec patroni /tmp/patroni.yml
