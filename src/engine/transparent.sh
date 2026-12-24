#!/bin/bash
# Worker 内嵌调用。只创建独立表和点对点链路，不修改宿主转发开关或放宽已有防火墙。
set -euo pipefail
action=$1 name=$2 marker=$3
shift 3
[[ $name =~ ^osb[0-9a-f]{12}$ ]]
exec 9>/run/opensandbox-net.lock
flock -w 5 9
pidfile="$marker.dns.pid"
cleanup() {
    # 校验进程参数，避免 PID 复用时误伤同机其他解析器。
    if [[ -s $pidfile ]]; then
        pid=$(cat "$pidfile")
        if [[ $pid =~ ^[1-9][0-9]*$ ]] && grep -Fzxq -- "--pid-file=$pidfile" "/proc/$pid/cmdline" 2>/dev/null; then
            kill "$pid" || true
        fi
        rm -f "$pidfile"
    fi
    if [[ -e /sys/class/net/$name ]]; then ip link del "$name"; fi
    if [[ -e /run/netns/$name ]]; then ip netns del "$name"; fi
    # 退出时依据落盘记录回收，即使 Worker 重启后关闭了 Docker 开关。
    if grep -Fxq docker "$marker"; then
        rules=$(iptables -w 5 -S)
        if grep -Fxq -- "-N $name" <<<"$rules"; then
            for direction in -i -o; do
                if iptables -w 5 -C DOCKER-USER "$direction" "$name" -j "$name" 2>/dev/null; then
                    iptables -w 5 -D DOCKER-USER "$direction" "$name" -j "$name"
                fi
            done
            iptables -w 5 -F "$name"
            iptables -w 5 -X "$name"
        fi
    fi
    tables=$(nft list tables)
    if grep -Fxq "table inet $name" <<<"$tables"; then nft delete table inet "$name"; fi
}
if [[ $action == down ]]; then cleanup; exit; fi
if [[ $action == audit ]]; then
    [[ -f $marker ]]
    nft -j list table inet "$name"
    exit
fi
docker=$1 uplink=$2 upload=$3 download=$4 connections=$5 rate=$6
dns=$7 zone_count=$8
shift 8
zones=()
for ((n=0;n<zone_count;n++)); do
    [[ $1 =~ ^[A-Za-z0-9.-]+$ ]]
    zones+=("--server=/$1/$dns")
    shift
done
for number in "$upload" "$download" "$connections" "$rate"; do [[ $number =~ ^[0-9]+$ ]]; done
# 白名单共享同一原子事务，双向同时撤权，保留限流状态及累计计数。
acl() {
    for endpoint in "$@"; do
        IFS=: read -r proto addr port <<<"$endpoint"
        [[ $proto =~ ^(tcp|udp)$ && $addr =~ ^[0-9.]+(/[0-9]+)?$ && $port =~ ^[0-9]+$ ]]
        echo "add rule inet $name outgoing ip daddr $addr $proto dport $port goto admitted"
        echo "add rule inet $name incoming ip saddr $addr $proto sport $port goto received"
    done
    echo "add rule inet $name outgoing counter drop comment \"denied\""
    echo "add rule inet $name incoming counter drop comment \"deniedReplies\""
}
if [[ $action == update ]]; then
    [[ -f $marker && -e /sys/class/net/$name ]]
    {
        echo "flush chain inet $name outgoing"
        echo "flush chain inet $name incoming"
        acl "$@"
    } | nft -f -
    exit
fi
[[ $action == up && $uplink =~ ^[a-zA-Z0-9_.-]{1,15}$ && -e /sys/class/net/$uplink ]]
[[ $(cat /proc/sys/net/ipv4/ip_forward) == 1 ]]
[[ ! -e /run/netns/$name && ! -e /sys/class/net/$name ]]
tables=$(nft list tables)
! grep -Fxq "table inet $name" <<<"$tables" || exit 1
# 节点需预留 198.18.0.0/15，按空闲 /30 分配，避免并发会话路由重叠。
routes=$(ip -4 route show)
# 上个租户断开后，NAT 回包可能仍在途。禁止复用尚有连接跟踪记录的源地址。
tracked=$(conntrack -L -f ipv4 -s 198.18.0.0/15)
for ((n=0;n<32768;n++)); do
    prefix="198.$((18+n/16384)).$((n/64%256))"
    base=$((n%64*4))
    if ! grep -Fq "$prefix.$base/30 " <<<"$routes" && ! grep -Fq "src=$prefix.$((base+2)) " <<<"$tracked"; then break; fi
done
((n<32768))
gw=$prefix.$((base+1))
guest=$prefix.$((base+2))
# 仅记录已通过资源冲突检查的实例，避免失败回收误删已有链路。
if [[ $docker == 1 ]]; then
    iptables -w 5 -S DOCKER-USER >/dev/null
    rules=$(iptables -w 5 -S)
    ! grep -Fxq -- "-N $name" <<<"$rules" || exit 1
    echo docker > "$marker"
else
    touch "$marker"
fi
ip netns add "$name"
trap cleanup EXIT
ip link add "$name" type veth peer name eth0 netns "$name"
# 先原子安装拒绝规则再启动链路。只接收已放行流量的回包，禁止访问本机和其他 veth。
{
cat <<RULES
table inet $name {
 chain outgoing {}
 chain incoming {}
RULES
if ((zone_count)); then
    # 只将到指定解析器的 53 端口映射到本实例监听器，禁止直接访问宿主。
    cat <<RULES
 chain dns_redirect { type nat hook prerouting priority dstnat; policy accept; iifname "$name" ip saddr $guest ip daddr $dns udp dport 53 dnat ip to $gw:10553; iifname "$name" ip saddr $guest ip daddr $dns tcp dport 53 dnat ip to $gw:10553; }
 chain input { type filter hook input priority -10; policy accept; iifname "$name" ip saddr $guest ip daddr $gw ct status dnat ct original ip daddr $dns meta l4proto { tcp, udp } th dport 10553 counter accept comment "dnsQueries"; ip daddr $gw meta l4proto { tcp, udp } th dport 10553 drop; iifname "$name" drop; }
 chain output { type filter hook output priority -10; policy accept; oifname "$name" ip saddr $gw ip daddr $guest ct direction reply meta l4proto { tcp, udp } th sport 10553 counter accept comment "dnsResponses"; oifname "$name" drop; }
RULES
else
    cat <<RULES
 chain input { type filter hook input priority -10; policy accept; iifname "$name" drop; }
 chain output { type filter hook output priority -10; policy accept; oifname "$name" drop; }
RULES
fi
if ((connections)); then
    echo " set sources { type ipv4_addr; flags dynamic; size 1; }"
fi
cat <<RULES
 chain admitted {
RULES
if ((upload)); then
    echo "  limit rate over $upload bytes/second burst 65536 bytes counter drop comment \"uploadLimited\""
fi
if ((rate)); then
    echo "  ct state new limit rate over $rate/second burst $rate packets counter drop comment \"rateLimited\""
fi
if ((connections)); then
    echo "  ct state new add @sources { ip saddr ct count over $connections } counter drop comment \"connectionLimited\""
fi
cat <<RULES
  counter accept comment "sent"
 }
 chain received {
  counter accept comment "received"
 }
 chain forward {
  type filter hook forward priority -10; policy accept;
RULES
# 两个方向分别共享令牌桶。只在已授权的目标上统计新流量，避免拒绝项消耗连接额度。
if ((download)); then
    echo "  oifname \"$name\" limit rate over $download bytes/second burst 65536 bytes counter drop comment \"downloadLimited\""
fi
cat <<RULES
  iifname "$uplink" oifname "$name" ip daddr $guest ct state established ct direction reply goto incoming
  oifname "$name" drop
  iifname "$name" oifname "$uplink" ip saddr $guest ct direction original goto outgoing
  iifname "$name" drop
 }
 chain snat_out { type nat hook postrouting priority srcnat; policy accept; iifname "$name" oifname "$uplink" ip saddr $guest masquerade; }
}
RULES
    acl "$@"
} | nft -f -
# nft 优先级 -10 已先行过滤。仅对本实例的指定端点和已建立回包越过 Docker 默认 DROP。
if [[ $docker == 1 ]]; then
    iptables -w 5 -N "$name"
    # 目的地址由前置 nft 链双向校验。Docker 只放行当前 veth、出口及连接方向。
    iptables -w 5 -A "$name" -i "$name" -o "$uplink" -s "$guest" -m conntrack --ctdir ORIGINAL --ctstate NEW,ESTABLISHED -j ACCEPT
    iptables -w 5 -A "$name" -i "$uplink" -o "$name" -d "$guest" -m conntrack --ctdir REPLY --ctstate ESTABLISHED -j ACCEPT
    iptables -w 5 -I DOCKER-USER -i "$name" -j "$name"
    iptables -w 5 -I DOCKER-USER -o "$name" -j "$name"
fi
ip addr add "$gw/30" dev "$name"

ip link set "$name" up
ip -n "$name" link set lo up
ip -n "$name" addr add "$guest/30" dev eth0
ip -n "$name" link set eth0 up
ip -n "$name" route add default via "$gw"
if ((zone_count)); then
    # 每个沙箱独享一个缓存，不读节点 hosts、默认 DNS 或全局 dnsmasq 配置。
    dnsmasq --conf-file=/dev/null --no-resolv --no-hosts --bind-interfaces --listen-address="$gw" --port=10553 \
        --pid-file="$pidfile" --cache-size=256 --max-cache-ttl=300 --stop-dns-rebind --local=/#/ "${zones[@]}" 9>&-
fi
trap - EXIT
