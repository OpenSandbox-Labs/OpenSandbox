#!/usr/bin/env bash
# Ubuntu 24.04。只有按需加载缺失块时才用 NBD 与 dm-clone。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
config=/etc/opensandbox/p2p
fail() { echo "$*" >&2; exit 1; }
mode=${OPENSANDBOX_DISTRIBUTION_MODE:-lazy}
[[ $mode == local || $mode == lazy ]] || fail 'OPENSANDBOX_DISTRIBUTION_MODE 必须为 local 或 lazy'

install_tools() {
  local packages=(dmsetup cryptsetup-bin util-linux mount kmod curl ca-certificates openssl)
  local modules=(dm_verity erofs overlay loop) module
  if [[ $mode == lazy ]]; then
    packages+=(nbd-client nbdkit)
    modules+=(nbd dm_clone)
    # nbd-client 的安装脚本可能先加载模块，首次加载前就要写好设备数和分区参数。
    echo 'options nbd nbds_max=256 max_part=0' >/etc/modprobe.d/opensandbox-nbd.conf
  fi
  # 验签节点只挂载签名包，不安装构建工具链。
  if [[ $1 == publisher ]]; then packages+=(erofs-utils); fi
  export DEBIAN_FRONTEND=noninteractive
  apt-get update
  apt-get -o DPkg::Lock::Timeout=180 install -y --no-install-recommends "${packages[@]}"
  if [[ $1 == publisher ]] && ! command -v mkcomposefs >/dev/null; then
    apt-get -o DPkg::Lock::Timeout=180 install -y --no-install-recommends meson ninja-build pkg-config gcc libc6-dev libssl-dev
    (
      tmp=$(mktemp -d)
      trap 'rm -rf "$tmp"' EXIT
      cd "$tmp"
      curl -fLsS --retry 3 https://codeload.github.com/containers/composefs/tar.gz/refs/tags/v1.0.8 -o src.tgz
      echo '2b2b11f9a25744c82e9e12b098eefd0ab42d56ae6322634c15f966b3a64926ef  src.tgz' | sha256sum -c -
      tar xzf src.tgz
      meson setup build composefs-1.0.8 -Dman=disabled -Dfuse=disabled --prefix=/usr/local
      meson install -C build
      ldconfig
    )
  fi
  for module in "${modules[@]}"; do
    if ! modprobe -n "$module" 2>/dev/null; then
      apt-get -o DPkg::Lock::Timeout=180 install -y --no-install-recommends "linux-modules-extra-$(uname -r)"
      break
    fi
  done
  printf '%s\n' "${modules[@]}" >/etc/modules-load.d/opensandbox-distribution.conf
  for module in "${modules[@]}"; do modprobe "$module" || fail "无法加载镜像分发内核模块 $module"; done
  udevadm settle
}
publisher_key() {
  local key=${OPENSANDBOX_DISTRIBUTION_SIGNING_KEY:-/etc/opensandbox/distribution.key}
  local pub=${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-/etc/opensandbox/distribution.pub}
  local cache=${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:-$PWD/.state}/distribution}
  [[ $key == /* && $pub == /* && $key != "$pub" && ! -L $key && ! -L $pub ]] || fail '请为签名私钥和公钥分别指定本机绝对路径'
  mkdir -p "$(dirname "$key")" "$(dirname "$pub")"
  # 只有首次安装能建立信任根。公钥已下发或私钥遗失时拒绝静默换钥。
  if [[ ! -e $key ]]; then
    [[ ! -e $pub && ! -d $cache/scoped ]] || fail '已有验证公钥或镜像缓存，拒绝生成新签名密钥，请恢复私钥'
    ( set -C; openssl genpkey -algorithm ed25519 >"$key" )
  fi
  [[ -f $key && -O $key ]] || fail '分发签名私钥必须属于当前用户'
  chmod 600 "$key"
  if [[ -e $pub ]]; then
    openssl pkey -in "$key" -pubout | cmp - "$pub" || fail '签名密钥与公钥不匹配'
  else
    ( set -C; openssl pkey -in "$key" -pubout >"$pub" )
  fi
  openssl pkey -pubin -in "$pub" -noout -text_pub | grep -qi '^ED25519' || fail '分发签名密钥必须为 Ed25519'
}
check_tools() {
  local tools=(veritysetup dmsetup losetup mount umount) tool targets
  if [[ $mode == lazy ]]; then tools+=(nbd-client nbdkit); fi
  if [[ $1 == publisher ]]; then tools+=(mkcomposefs mkfs.erofs openssl); fi
  for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null || fail "缺少 $tool"
  done
  [[ -c /dev/mapper/control && -c /dev/loop-control ]] || fail '需要 device-mapper 和 loop 设备'
  targets=$(dmsetup targets)
  grep -qw verity <<<"$targets" || fail '缺少 dm-verity'
  grep -qw erofs /proc/filesystems && grep -qw overlay /proc/filesystems || fail '需要 EROFS 与 OverlayFS'
  if [[ $mode == lazy ]]; then
    grep -qw clone <<<"$targets" || fail '按需加载需要 dm-clone'
    nbdkit curl --dump-plugin >/dev/null || fail '缺少 nbdkit curl 插件'
    [[ -b /dev/nbd255 && $(cat /sys/module/nbd/parameters/max_part) == 0 ]] ||
      fail '检查 NBD 设备数量与分区参数。已使用的模块需安排重启，禁止在线卸载。'
  fi
}
client_config() {
  local name=$1 ip=$2 port=$3 bind=$4 seed=$5 manager=$6
  # 普通节点完成校验后由本地只读包供数，代理只需短期保留分片。种子节点独立承担长期缓存。
  local ttl=90s interval=15s
  if [[ $seed == true ]]; then ttl=21600s; interval=60s; fi
  cat <<EOF
host: {hostname: "$name", ip: "$ip"}
manager: {addr: "http://$manager:65003"}
# 调度器重建后快速重报节点，避免默认五分钟内所有小分片退回源站。
scheduler: {announceInterval: 10s}
seedPeer: {enable: $seed, type: $([[ $seed == true ]] && echo super || echo normal)}
download: {protocol: tcp, bandwidthLimit: 128MB, backToSourceBandwidthLimit: 32MB, concurrentPieceCount: 4}
upload:
  server: {ip: "$bind", port: $port}
  bandwidthLimit: 64MB
storage:
  server: {ip: "$bind", tcpPort: $((port+5)), quicPort: $((port+6))}
  dir: /var/lib/dragonfly/
  keep: true
gc:
  interval: $interval
  policy: {taskTTL: $ttl, diskThreshold: 20GB, diskHighThresholdPercent: 80, diskLowThresholdPercent: 60}
proxy:
  server: {ip: 127.0.0.1, port: 65001}
  rules:
    # dfdaemon 默认让小于等于 16 MiB 的 Range 直接回源。分片必须上报调度器，后续 Worker 才能复用。
    - regex: '/distribution/v2/public/packs/[0-9a-f]{64}[.]erofs'
      schedulingPolicy: always
  prefetch: false
health: {server: {ip: 127.0.0.1}}
metrics: {server: {ip: 127.0.0.1}}
stats: {server: {ip: 127.0.0.1}}
log: {level: error}
EOF
}
network() {
  command -v wg >/dev/null && command -v nft >/dev/null || fail '请先安装 wireguard-tools 和 nftables'
  [[ -n $(wg show wg-osb peers) ]] || fail '需要已认证的 wg-osb 对端'
  ip=$(ip -4 -o addr show dev wg-osb scope global | awk '{split($4,a,"/");print a[1]}')
  manager=$(sed -n 's/^MANAGER_IP=//p' /etc/opensandbox/p2p.env)
  for addr in "$manager" "$ip"; do
    [[ $addr =~ ^(10\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.)[0-9.]+$ ]] || fail '仅支持专用私网 IPv4'
  done
  [[ ${manager%.*} == "${ip%.*}" ]] || fail 'wg-osb 需使用专用 /24 网段'
  # 一个公钥只代表一个节点，禁止对端用宽网段冒充其他 Worker。
  while read -r _ peer; do
    [[ $peer == "${ip%.*}."* && $peer =~ ^[0-9.]+/32$ && $peer != "$ip/32" ]] || fail '每个 wg-osb 对端必须分配唯一同网段 /32'
  done < <(wg show wg-osb allowed-ips)
  systemctl is-active --quiet wg-quick@wg-osb || fail '请通过 wg-quick@wg-osb 管理专用隧道'
  local trusted='"wg-osb"'
  if [[ $manager == "$ip" ]]; then trusted+=', "osb-p2p"'; fi
  install -d -m700 "$config"
  # Linux 可从其他接口接收发往隧道 IP 的包。在 Docker DNAT 之前阻断，重启后先装载规则。
  cat >"$config/guard.nft" <<EOF
table inet osb_distribution
flush table inet osb_distribution
table inet osb_distribution {
  # dfdaemon 在 Worker 之外运行。租约随策略续期，Worker 失联后停止对外提供临时分片。
  set sharing { type ifname; flags timeout; timeout 45s; }
  chain upload_limit {}
  chain guard {
    type filter hook prerouting priority -150; policy accept;
    # 本机 dfdaemon 的回源回调使用与种子节点相同的短期授权。
    iifname "lo" ip daddr $ip tcp dport 65112 accept
    iifname "wg-osb" ip daddr $ip tcp dport { 4000, 4005 } iifname != @sharing drop
    iifname "wg-osb" ip daddr $ip udp dport 4006 iifname != @sharing drop
    iifname != { $trusted } ip daddr $ip tcp dport { 4000, 4005, 4010, 4015, 4020, 4025, 8002, 65003, 65112 } drop
    iifname != { $trusted } ip daddr $ip udp dport 4006 drop
  }
  # 隧道中断时不能借默认路由明文出站。覆盖本机与 Compose 转发的数据。
  chain egress {
    type filter hook postrouting priority -150; policy accept;
    ip daddr ${ip%.*}.0/24 oifname != { "wg-osb", "lo" } drop
    oifname "wg-osb" ip saddr $ip tcp sport { 4000, 4005 } oifname != @sharing drop
    oifname "wg-osb" ip saddr $ip udp sport 4006 oifname != @sharing drop
    oifname "wg-osb" ip saddr $ip tcp sport { 4000, 4005, 65112 } jump upload_limit
    oifname "wg-osb" ip saddr $ip udp sport 4006 jump upload_limit
  }
}
EOF
  install -d /etc/systemd/system/wg-quick@wg-osb.service.d
  cat >/etc/systemd/system/wg-quick@wg-osb.service.d/opensandbox-p2p.conf <<EOF
[Service]
ExecStartPre=/usr/sbin/nft -f $config/guard.nft
EOF
  systemctl daemon-reload
  systemctl enable wg-quick@wg-osb
  nft -f "$config/guard.nft"
  docker info >/dev/null
}
cluster() {
  [[ $ip == "$manager" ]] || fail '请在 Manager 主机执行'
  for secret in password jwt; do
    [[ -s $config/$secret ]] || openssl rand -hex 32 >"$config/$secret"
  done
  cat >"$config/manager.yaml" <<EOF
server:
  grpc: {advertiseIP: "$ip", listenIP: 0.0.0.0, port: {start: 65003, end: 65003}}
  rest: {addr: "127.0.0.1:8080"}
auth: {jwt: {key: "$(<"$config/jwt")"}}
database:
  type: postgres
  postgres: {host: postgres, user: postgres, password: "$(<"$config/password")", dbname: manager, migrate: true}
  redis: {addrs: ["redis:6379"]}
EOF
  cat >"$config/scheduler.yaml" <<EOF
server: {advertiseIP: "$ip", listenIP: 0.0.0.0, port: 8002}
manager: {addr: "manager:65003", schedulerClusterID: 1}
database: {redis: {addrs: ["redis:6379"]}}
job: {enable: false}
EOF
  client_config seed-a "$ip" 4010 0.0.0.0 true manager >"$config/seed-a.yaml"
  client_config seed-b "$ip" 4020 0.0.0.0 true manager >"$config/seed-b.yaml"
  MANAGER_IP=$ip docker compose -f compose.p2p.yaml up -d --wait --wait-timeout 240
}
peer() {
  [[ $ip != "$manager" ]] && ip route get "$manager" | grep -q 'dev wg-osb ' || fail 'Worker 需通过 wg-osb 连接独立 Manager'
  client_config "worker-${ip//./-}" "$ip" 4000 "$ip" false "$manager" >"$config/peer.yaml"
  local image=dragonflyoss/client:v1.5.16
  docker image inspect "$image" >/dev/null 2>&1 || docker pull "$image"
  docker rm -f opensandbox-dfdaemon >/dev/null 2>&1 || true
  docker run -d --name opensandbox-dfdaemon --network host --restart unless-stopped --log-driver local \
    -v "$config/peer.yaml:/etc/dragonfly/dfdaemon.yaml:ro" -v opensandbox-dfdaemon:/var/lib/dragonfly "$image"
  for ((i=0;i<60;i++)); do
    docker exec opensandbox-dfdaemon /bin/grpc_health_probe -addr=unix:///var/run/dragonfly/dfdaemon.sock 2>/dev/null && return
    sleep 2
  done
  fail 'dfdaemon 启动失败'
}
case ${1:-} in
  render) client_config worker-test 10.42.0.2 4000 10.42.0.2 false 10.42.0.1 ;;
  install) install_tools verifier; check_tools verifier ;;
  publisher)
    [[ ${OPENSANDBOX_REMOTE_WORKER:-0} != 1 ]] || fail '远端 Worker 只能验签'
    install_tools publisher; check_tools publisher; publisher_key ;;
  check) check_tools verifier ;;
  init)
    if [[ ${OPENSANDBOX_REMOTE_WORKER:-0} == 1 ]]; then
      check_tools verifier
      openssl pkey -pubin -in "${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-/etc/opensandbox/distribution.pub}" -noout || fail '验签节点需要预配分发公钥'
    else
      check_tools publisher
      publisher_key
    fi ;;
  cluster) network; cluster ;;
  peer) network; peer ;;
  *) fail 'distribution.sh install|publisher|check|init|cluster|peer|render' ;;
esac
