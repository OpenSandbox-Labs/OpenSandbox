#!/usr/bin/env bash
# 通用 Kubernetes，独立业务命名空间。预装 Zalando Operator（开启跨节点反亲和、
# 配置 WAL_S3_BUCKET 和备份/克隆身份），Redis 密码由外部 Secret 管理。
set -euo pipefail
cd "$(dirname "$0")"
ns=${OPENSANDBOX_K8S_NAMESPACE:?}
[[ $ns =~ ^[a-z][a-z0-9-]{1,44}[a-z0-9]$ && $ns != default && $ns != kube-* ]] || exit 2
k(){ kubectl -n "$ns" "$@"; }
pg(){
  jq -n --arg ns "$ns" --arg name "$1" --arg uid "${2:-}" --arg ts "${3:-}" '
    {apiVersion:"acid.zalan.do/v1",kind:"postgresql",metadata:{name:$name,namespace:$ns},
     spec:{teamId:"os",numberOfInstances:3,volume:{size:"40Gi"},users:{opensandbox:[]},
       databases:{opensandbox:"opensandbox"},postgresql:{version:"16",parameters:{archive_timeout:"60s"}},
       patroni:{synchronous_mode:true,synchronous_mode_strict:true},
       env:[{name:"USE_WALG_BACKUP",value:"true"},{name:"USE_WALG_RESTORE",value:"true"},
            {name:"BACKUP_SCHEDULE",value:"15 1 * * *"}]}}
    | if $uid!="" then .spec.clone={cluster:"os-control",uid:$uid,timestamp:$ts}
      | .spec.numberOfInstances=1 | del(.spec.patroni) else . end'
}
primary(){
  k get pods -l "cluster-name=$1,spilo-role=master" -o json |
    jq -er '[.items[]|select(.metadata.deletionTimestamp==null and any(.status.conditions[]?;.type=="Ready" and .status=="True"))]|select(length==1)|.[0].metadata.name'
}
sql(){
  k exec "$1" -c postgres -- psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d opensandbox -c "$2"
}
spread(){
  k get pods -l "$1" -o json | jq -e '
    [.items[]|select(.metadata.deletionTimestamp==null and any(.status.conditions[]?;.type=="Ready" and .status=="True"))] |
    length==3 and ([.[].spec.nodeName]|unique|length)==3' >/dev/null
}
case ${1:-} in
  render) pg os-control ;;
  install)
    : "${REDIS_CHART_VERSION:?请指定 Bitnami Redis chart 固定版本}"
    k get secret opensandbox-redis-auth -o name
    pg os-control | k apply -f -
    helm upgrade --install opensandbox-redis oci://registry-1.docker.io/bitnamicharts/redis \
      --version "$REDIS_CHART_VERSION" -n "$ns" -f redis.yaml --atomic --timeout 15m
    for i in {1..120}; do
      if spread cluster-name=os-control && spread app.kubernetes.io/instance=opensandbox-redis; then
        k get svc os-control opensandbox-redis-master -o name
        sql "$(primary os-control)" "select count(*) from pg_stat_replication where sync_state in ('sync','quorum')" | grep -Eq '^[12]$'
        exit 0
      fi
      sleep 5
    done
    exit 1 ;;
  bind)
    # 仅为新环境显式绑定，避免在升级中偷偷切换原有数据库。全程管道传递秘密。
    [[ ${CONFIRM_BIND:-} == "$ns" ]] || exit 2
    k get secret opensandbox-config -o json | jq -e '
      (.data|has("artifact-access") and has("artifact-secret")) and
      (.data|has("database-url") or has("redis-url")|not)' >/dev/null
    k get secret opensandbox.os-control.credentials.postgresql.acid.zalan.do opensandbox-redis-auth -o json |
      jq -er '
        (.items[]|select(.metadata.name=="opensandbox-redis-auth").data["redis-password"]|@base64d|@uri) as $redis |
        (.items[]|select(.metadata.name|startswith("opensandbox.os-control.")).data.password|@base64d|@uri) as $pg |
        select(($redis|length)>0 and ($pg|length)>0) |
        {data:{"database-url":("postgres://opensandbox:"+$pg+"@os-control:5432/opensandbox?sslmode=require"|@base64),
               "redis-url":("redis://:"+$redis+"@opensandbox-redis-master:6379/0"|@base64)}}' |
      k patch secret opensandbox-config --type=merge --patch-file=/dev/stdin -o name ;;
  gateway)
    # 仅允许受信上游 TLS 代理的来源网段，集群须有支持源地址限制的 LB 控制器。
    jq -n --arg ns "$ns" --arg cidr "${GATEWAY_SOURCE_CIDR:?}" '
      select($cidr|test("^[0-9.]+/([1-9]|[12][0-9]|3[0-2])$")) |
      {apiVersion:"v1",kind:"Service",metadata:{name:"opensandbox-gateway",namespace:$ns},
       spec:{type:"LoadBalancer",loadBalancerSourceRanges:[$cidr],selector:{app:"opensandbox-api"},
             ports:[{name:"http",port:80,targetPort:18789}]}}' | k apply -f - ;;
  drill)
    # 用两个事务界定恢复点。克隆必须看到前一个事务、看不到后一个事务。
    src=$(primary os-control)
    uid=$(k get postgresql.acid.zalan.do os-control -o jsonpath='{.metadata.uid}')
    [[ -n $uid ]]
    suffix=$(openssl rand -hex 6)
    target=os-dr-$suffix
    table=public.pitr_$suffix
    sql "$src" "create table $table (id integer primary key); insert into $table values (1)"
    at=$(sql "$src" "select to_char(clock_timestamp() at time zone 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"+00:00\"')")
    sql "$src" "insert into $table values (2)"
    wal=$(sql "$src" "select pg_walfile_name(pg_current_wal_lsn())")
    sql "$src" 'select pg_switch_wal()'
    for i in {1..90}; do
      [[ $(sql "$src" "select last_archived_wal from pg_stat_archiver") < "$wal" ]] || break
      [[ $i != 90 ]]; sleep 2
    done
    echo "恢复点 $at，演练集群 $target，源表 $table"
    pg "$target" "$uid" "$at" | k create -f -
    for i in {1..240}; do
      if pod=$(primary "$target"); then
        [[ $(sql "$pod" "select string_agg(id::text,',' order by id) from $table") == 1 ]]
        [[ $(sql "$src" "select count(*) from $table") == 2 ]]
        sql "$src" "drop table $table"
        echo "PASS PITR，保留 $target 供复核，请按存储策略回收"
        exit 0
      fi
      sleep 5
    done
    exit 1 ;;
  *) echo 'cluster.sh render|install|bind|gateway|drill' >&2; exit 2 ;;
esac
