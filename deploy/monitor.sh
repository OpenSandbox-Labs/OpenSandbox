#!/usr/bin/env bash
# 独立目录、独立低权限 UID，不更改宿主的 Docker 网络或既有监控服务。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
state="${OPENSANDBOX_STATE:-$PWD/.state}"
port="${OPENSANDBOX_PORT:-18789}"
prom="${OPENSANDBOX_PROMETHEUS_PORT:-19090}"
am="${OPENSANDBOX_ALERTMANAGER_PORT:-19093}"
grafana="${OPENSANDBOX_GRAFANA_PORT:-13000}"
node="${OPENSANDBOX_NODE_EXPORTER_PORT:-19100}"
exporter="${OPENSANDBOX_EXPORTER_PORT:-19101}"
# 端口会写入配置模板，不能把任意字符串解释成目标地址或新的通知规则。
for number in "$port" "$prom" "$am" "$grafana" "$node" "$exporter";do
  [[ "$number" =~ ^[1-9][0-9]{0,4}$ && "$number" -le 65535 ]] || { echo "监控端口无效" >&2;exit 2; }
done
cache="$PWD/.cache/monitor"
mkdir -p "$cache"
exec 8>"$state/monitor.lock"
flock 8
[[ "$(stat -c '%u %a' "$state")" = "0 700" ]] || exit 1
project=$(cat "$state/project")
[[ "$project" =~ ^opensandbox-[a-f0-9]{10}$ ]] || exit 1
if [[ ! -f "$state/monitor-home" ]];then
  base="${OPENSANDBOX_MON_BASE:-/var/lib}"
  dir="$base/$project-monitor"
  mkdir -m 0711 -- "$dir"
  echo "$dir" > "$state/monitor-home"
  while true; do
    uid=$(shuf -i 52000-62000 -n1)
    if ! getent passwd "$uid" | grep -q . && ! getent group "$uid" | grep -q .; then break; fi
  done
  echo "$uid" > "$state/monitor-uid"
fi
dir=$(cat "$state/monitor-home")
uid=$(cat "$state/monitor-uid")
[[ "$dir" = /*/"$project-monitor" && ! -L "$dir" && "$(stat -c %u "$dir")" = 0 ]] || exit 1
bin="$dir/bin"
config="$dir/config"
data="$dir/data"
mkdir -p "$bin" "$config" "$config/grafana/datasources" "$config/grafana/dashboards" "$config/grafana/plugins" "$config/grafana/alerting" "$config/dashboards" "$data"
chmod 755 "$bin"
chmod 700 "$data"
chown "$uid:$uid" "$data"
log="$state/monitor-logs"
mkdir -p "$log"
names=(node_exporter prometheus alertmanager grafana)

is_running() {
  local app="$1" pid
  [[ -s "$state/$app.pid" ]] || return 1
  pid=$(cat "$state/$app.pid")
  [[ "$pid" =~ ^[0-9]+$ && "/proc/$pid/exe" -ef "$bin/$app" ]]
}

stop_all() {
  for app in "${names[@]}"; do
    if is_running "$app"; then
      kill -TERM "$(cat "$state/$app.pid")"
      for _ in {1..150};do if ! is_running "$app";then break;fi;sleep .1;done
      if is_running "$app"; then echo "$app 仍在退出" >&2;exit 1;fi
    fi
    rm -f "$state/$app.pid"
  done
}
case "${1:-up}" in
  stop) stop_all; exit ;;
  restart) stop_all ;;
  status) for app in "${names[@]}";do if is_running "$app"; then echo "$app 运行中";else echo "$app 未运行";fi; done;exit ;;
  up|setup) ;;
  *) exit 2 ;;
esac
case "$(uname -m)" in
  x86_64) arch=amd64 ;;
  aarch64) arch=arm64 ;;
  *) exit 1 ;;
esac
install_one() {
  local app="$1" ver="$2" digest="$3" src tgz
  if [[ "$arch" = arm64 ]];then digest="$4";fi
  if [[ -x "$bin/$app" && -f "$dir/$app.$digest" ]] && [[ "$app" != grafana || -d "$dir/grafana/data/plugins-bundled" ]];then return; fi
  if is_running "$app";then echo "请先停止旧版监控进程" >&2;exit 1;fi
  src="https://github.com/prometheus/$app/releases/download/v$ver/$app-$ver.linux-$arch.tar.gz"
  if [[ "$app" = grafana ]];then src="https://dl.grafana.com/oss/release/grafana-$ver.linux-$arch.tar.gz";fi
  tgz="$cache/$app.tgz"
  if [[ ! -s "$tgz" ]];then
    # 不同状态目录可并行初始化，未下载完整的归档对其他部署不可见。
    curl -fLsS --max-time 420 --retry 3 "$src" -o "$tgz.$$.tmp" || { rm -f "$tgz.$$.tmp";exit 1; }
    mv "$tgz.$$.tmp" "$tgz"
  fi
  printf '%s  %s\n' "$digest" "$tgz" | sha256sum --status -c - || { rm -f "$tgz";echo "$app 校验失败" >&2;exit 1; }
  if [[ "$app" = grafana ]];then
    mkdir -p "$dir/grafana"
    tar -xzf "$tgz" --no-same-owner --strip-components=1 -C "$dir/grafana" "grafana-$ver/bin/grafana" "grafana-$ver/conf" "grafana-$ver/public" "grafana-$ver/data/plugins-bundled"
    mv "$dir/grafana/bin/grafana" "$bin/$app"
    chmod -R u=rwX,go=rX "$dir/grafana"
  else
    tar -xzf "$tgz" --no-same-owner --strip-components=1 -C "$bin" "$app-$ver.linux-$arch/$app"
    if [[ "$app" = prometheus ]]; then
      tar -xzf "$tgz" --no-same-owner --strip-components=1 -C "$bin" "$app-$ver.linux-$arch/promtool"
      chmod 755 "$bin/promtool"
    fi
  fi
  chmod 755 "$bin/$app"
  touch "$dir/$app.$digest"
  if [[ "${OPENSANDBOX_MON_KEEP_CACHE:-0}" != 1 ]];then rm -f "$tgz";fi
}
install_one node_exporter 1.13.1 5c00c5234f1ee45900b25539a5a0ab82146a098c15c16a4ec3bc855b597a6477 96d82b3b261803f89815b325601cbbc58f49cd8265617bfde1527211934bdd48
install_one prometheus 3.17.0 9a73a05033c76ccec9dba2285eabdd897d347186908fa79417356f915fdb9427 149efa3659ecb9b656f49ed1c3f6527e5d069730a0f7f54e072afa8f2377ae04
install_one alertmanager 0.35.1 626bb9ae4486e14044705a6d6a0394f2ad8e3bf40df918f18f15b3d3775aa069 780c75de6941bcb31f2663679d190c9b62a714f5de5fb1e449213b4240e1279c
install_one grafana 13.4.0 536489fe267a1679697abd4b389223e0ed3a58a94837590ca4cf422ffe8c8d23 83c3437a4033011f69aeee0400c482bf54bc7abcd14cd3535a3accb5fc4fbcf4
if [[ "${1:-up}" = setup ]]; then exit; fi
for key in alerts.key grafana.key grafana.secret; do
  if [[ ! -s "$state/$key" ]];then openssl rand -hex 24 >"$state/$key";fi
  install -o "$uid" -g "$uid" -m 0400 "$state/$key" "$config/$key"
done
# Prometheus 会将规则路径还原为真实路径。若父目录不可遍历，只在子进程的私有挂载空间映射监控目录。
view="$dir"
isolate=()
if ! setpriv --reuid "$uid" --regid "$uid" --clear-groups -- test -x "$dir";then
  view=/mnt
  isolate=(unshare --mount --propagation private -- bash -ec 'mount --bind "$1" /mnt;shift;exec "$@"' mount-monitor "$dir")
fi
cp deploy/monitor/rules.yml "$config/"
cp deploy/monitor/{runtime,capacity,tenants}.json "$config/dashboards/"
if [[ ${OPENSANDBOX_EXECUTOR:-local} == kubernetes ]]; then
  cp deploy/monitor/ack.json "$config/dashboards/"
else
  # 升级会复用监控目录。只撤下 OpenSandbox 提供的集群看板，交给 Grafana 同步数据库。
  rm -f "$config/dashboards/ack.json"
fi
render() {
  sed -e "s|@ROOT@|$view|g" -e "s|@PORT@|$port|g" -e "s|@PROM@|$prom|g" -e "s|@GRAFANA@|$grafana|g" \
    -e "s|@AM@|$am|g" -e "s|@EXPORTER@|$exporter|g" -e "s|@NODE@|$node|g" "deploy/monitor/$1" > "$config/$2"
}
render prometheus.yml prometheus.yml
render alertmanager.yml alertmanager.yml
render grafana.ini grafana.ini
render dashboards.yml grafana/dashboards/opensandbox.yml
render datasources.yml grafana/datasources/opensandbox.yml
chown -R "0:$uid" "$config"
chmod -R u=rwX,g=rX,o= "$config"
"$bin/promtool" check config "$config/prometheus.yml"
launch() {
  local name=$1 url=$2
  shift 2
  if is_running "$name";then return;fi
  if [[ -s "$log/$name.log" ]]; then mv -f "$log/$name.log" "$log/$name.previous";fi
  setsid "${isolate[@]}" setpriv --reuid "$uid" --regid "$uid" --clear-groups --no-new-privs \
    env -i HOME="$view/data" PATH=/usr/bin:/bin GOMAXPROCS=2 GOMEMLIMIT=256MiB \
    "$view/bin/$name" "$@" 8>&- <<<'' >>"$log/$name.log" 2>&1 &
  echo "$!" > "$state/$name.pid"
  for _ in {1..180};do
    if is_running "$name" && curl --noproxy '*' --max-time 1 -fs "$url" -o "$state/monitor-health"; then
      rm -f "$state/monitor-health";echo "$name 就绪";return
    fi
    [[ -d "/proc/$!" ]] || break
    sleep .25
  done
  echo "$name 未就绪，请检查 $log/$name.log" >&2
  exit 1
}
# 沙箱挂载路径包含工作区和实例标识。宿主只采根盘，工作盘水位由业务 Exporter 按节点聚合。
launch node_exporter "http://127.0.0.1:$node/metrics" --web.listen-address="127.0.0.1:$node" \
  --collector.disable-defaults --collector.cpu --collector.meminfo --collector.loadavg --collector.diskstats \
  --collector.filesystem --collector.filesystem.mount-points-include='^/$' \
  --collector.netdev --collector.pressure --collector.time --collector.stat
launch alertmanager "http://127.0.0.1:$am/-/ready" --web.listen-address="127.0.0.1:$am" --cluster.listen-address= \
  --config.file="$view/config/alertmanager.yml" --storage.path="$view/data/am"
launch prometheus "http://127.0.0.1:$prom/-/ready" --web.listen-address="127.0.0.1:$prom" \
  --config.file="$view/config/prometheus.yml" --storage.tsdb.path="$view/data/prom" --storage.tsdb.retention.time=48h \
  --storage.tsdb.retention.size=192MB --query.max-concurrency=4
launch grafana "http://127.0.0.1:$grafana/api/health" server --homepath "$view/grafana" --config "$view/config/grafana.ini"
