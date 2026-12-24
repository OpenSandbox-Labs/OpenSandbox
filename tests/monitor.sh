#!/usr/bin/env bash
# 与现有 OpenSandbox、监控和数据库完全分离。即使由正在运行的实例目录调用，也只操作本次启动的进程和卷。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
[[ "$EUID" == 0 ]] || { echo '监控验收需以 root 运行' >&2;exit 2; }
bin="$PWD/target/debug/opensandbox"
[[ -x "$bin" && -x .cache/runsc && -s .cache/image ]] || { echo '请先构建调试版和 Guest 镜像' >&2;exit 2; }
work="$(mktemp -d "$PWD/.cache/monitor-test.XXXXXXXXXX")"
export OPENSANDBOX_STATE="$work/state" OPENSANDBOX_MON_BASE="$work" OPENSANDBOX_MON_KEEP_CACHE=1 TMPDIR="$work"
export OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)" OPENSANDBOX_NODE="monitor-${work##*.}"
export OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_ONCALL_PORT=0 OPENSANDBOX_ESCALATE_SECONDS=8
unset OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_POOL_ID OPENSANDBOX_OTLP_PORT OPENSANDBOX_CLUSTER_ENDPOINTS OPENSANDBOX_TEST_SMTP
mkdir "$OPENSANDBOX_STATE"
project="opensandbox-$(openssl rand -hex 5)"
echo "$project" > "$OPENSANDBOX_STATE/project"
export DOCKER_CONFIG="$work/docker"
mkdir "$DOCKER_CONFIG"
touch "$work/env"
install -m 0644 deploy/init-pg.sh "$work/init-pg.sh"
cat >"$work/test.yml" <<EOF
services:
  pg:
    restart: "no"
    volumes: ["$work/init-pg.sh:/docker-entrypoint-initdb.d/opensandbox.sh:ro"]
  redis:
    restart: "no"
EOF
docker_local=(docker --host unix:///var/run/docker.sock)
compose=("${docker_local[@]}" compose --env-file "$work/env" -p "$project" -f "$PWD/compose.deps.yaml" -f "$work/test.yml")
cleanup() {
  local status=$? failed=0
  trap - EXIT INT TERM
  set +e
  if [[ -s "$OPENSANDBOX_STATE/monitor-home" ]]; then
    bash deploy/monitor.sh stop >>"$work/stop.log" 2>&1 || failed=1
  fi
  if [[ -d "$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE" ]];then
    for role in exporter api worker;do
      "$bin" "$role-down" >>"$work/stop.log" 2>&1 || failed=1
    done
    # 复用节点的清理校验，检查运行实例、执行锁和未释放的挂载点，再删除临时文件。
    "$bin" clean-test >>"$work/stop.log" 2>&1 || failed=1
  fi
  if [[ -f "$work/composed" ]];then
    "${compose[@]}" down -v --timeout 8 >>"$work/stop.log" 2>&1 || failed=1
    for kind in container volume network;do
      args=(-q)
      if [[ "$kind" == container ]];then args+=(-a);fi
      rest=$("${docker_local[@]}" "$kind" ls "${args[@]}" --filter "label=com.docker.compose.project=$project") || failed=1
      [[ -z "$rest" ]] || failed=1
    done
  fi
  if [[ "$failed" == 0 ]];then
    rm -rf -- "$work"
    echo 'PASS 已回收临时监控、服务、容器、卷和网络'
  else
    echo "回收失败，请检查本次隔离目录 $work" >&2
    status=1
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# 内核同时分配不重复的回环端口。各进程仍须成功独占监听，失败时清理本项目并退出。
ports=$(node --input-type=module <<'JS'
import {createServer} from 'node:net'
import {once} from 'node:events'
const servers=Array.from({length:10},()=>createServer().listen(0,'127.0.0.1'))
await Promise.all(servers.map(s=>once(s,'listening')))
console.log(servers.map(s=>s.address().port).join(' '))
for(const s of servers) s.close()
JS
)
read -r OPENSANDBOX_PG_PORT OPENSANDBOX_REDIS_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_PORT OPENSANDBOX_EXPORTER_PORT \
  OPENSANDBOX_NODE_EXPORTER_PORT OPENSANDBOX_PROMETHEUS_PORT OPENSANDBOX_ALERTMANAGER_PORT OPENSANDBOX_GRAFANA_PORT OPENSANDBOX_ONCALL_PORT <<<"$ports"
export OPENSANDBOX_PG_PORT OPENSANDBOX_REDIS_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_PORT OPENSANDBOX_EXPORTER_PORT
export OPENSANDBOX_NODE_EXPORTER_PORT OPENSANDBOX_PROMETHEUS_PORT OPENSANDBOX_ALERTMANAGER_PORT OPENSANDBOX_GRAFANA_PORT OPENSANDBOX_ONCALL_PORT
export OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"

# 本次验收只使用现场生成的短期凭据，不加载既有安装的数据库配置、通知密钥或 Grafana 账号。
for file in pg-root pg-user redis-token worker.key admin.key session.key demo.key other.key;do
  openssl rand -hex 32 >"$OPENSANDBOX_STATE/$file"
done
{
  sed 's/^/requirepass /' "$OPENSANDBOX_STATE/redis-token"
  printf 'maxmemory 128mb\nmaxmemory-policy noeviction\nsave ""\nappendonly no\n'
} > "$OPENSANDBOX_STATE/redis.conf"
chmod 0444 "$OPENSANDBOX_STATE/pg-root" "$OPENSANDBOX_STATE/pg-user" "$OPENSANDBOX_STATE/redis.conf"
touch "$work/composed"
"${compose[@]}" up --pull never -d --wait --wait-timeout 90 >"$work/compose.log" 2>&1 || { echo '临时 PG / Redis 未就绪，请检查本机锁定镜像' >&2;exit 1; }
echo "PASS 临时数据库已就绪，KVM 设备 $([[ -e /dev/kvm ]] && echo 存在 || echo 不存在)"
"$bin" worker-up
"$bin" api-up
"$bin" exporter-up
bash deploy/monitor.sh up || {
  # 只回显程序报错的有限类型，避免输出部署目录里的口令和通知地址。
  grep -hoiE 'permission denied|no such file or directory|address already in use|operation not permitted|no space left on device|read-only file system|invalid argument|error loading rule file' "$OPENSANDBOX_STATE"/monitor-logs/*.log | sort -u >&2 || true
  exit 1
}
if [[ ${OPENSANDBOX_EXECUTOR:-} == kubernetes ]]; then
  # 仅让这个临时 Exporter 无法查询集群，不撤销真实 ServiceAccount 的权限。
  node tests/ack-monitor.mjs
  "$bin" exporter-down
  OPENSANDBOX_KUBECTL=/usr/bin/false "$bin" exporter-up
  node tests/ack-monitor.mjs failure
  "$bin" exporter-down
  "$bin" exporter-up
  node tests/ack-monitor.mjs
else
  node tests/monitor.mjs
  node tests/ack-monitor.mjs
fi
