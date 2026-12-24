#!/bin/bash
# Worker 内嵌调用。只创建独立表和点对点链路，不修改宿主转发开关或放宽已有防火墙。
set -euo pipefail
action=$1 name=$2 marker=$3
shift 3
[[ $name =~ ^osb[0-9a-f]{12}$ ]]
exec 9>/run/opensandbox-net.lock
flock -w 5 9
cleanup() {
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
docker=$1 uplink=$2
shift 2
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
 chain input { type filter hook input priority -10; policy accept; iifname "$name" drop; }
 chain output { type filter hook output priority -10; policy accept; oifname "$name" drop; }
 chain forward {
  type filter hook forward priority -10; policy accept;
  iifname "$uplink" oifname "$name" ip daddr $guest ct state established ct direction reply accept
  oifname "$name" drop
RULES
for endpoint in "$@"; do
    IFS=: read -r proto addr port <<<"$endpoint"
    [[ $proto =~ ^(tcp|udp)$ && $addr =~ ^[0-9.]+$ && $port =~ ^[0-9]+$ ]]
    echo "  iifname \"$name\" oifname \"$uplink\" ip saddr $guest ip daddr $addr $proto dport $port ct direction original accept"
done
cat <<RULES
  iifname "$name" drop
 }
 chain snat_out { type nat hook postrouting priority srcnat; policy accept; iifname "$name" oifname "$uplink" ip saddr $guest masquerade; }
}
RULES
} | nft -f -
# nft 优先级 -10 已先行过滤。仅对本实例的指定端点和已建立回包越过 Docker 默认 DROP。
if [[ $docker == 1 ]]; then
    iptables -w 5 -N "$name"
    for endpoint in "$@"; do
        IFS=: read -r proto addr port <<<"$endpoint"
        iptables -w 5 -A "$name" -i "$name" -o "$uplink" -s "$guest" -d "$addr" -p "$proto" --dport "$port" -m conntrack --ctdir ORIGINAL --ctstate NEW,ESTABLISHED -j ACCEPT
        iptables -w 5 -A "$name" -i "$uplink" -o "$name" -s "$addr" -d "$guest" -p "$proto" --sport "$port" -m conntrack --ctdir REPLY --ctstate ESTABLISHED -j ACCEPT
    done
    iptables -w 5 -I DOCKER-USER -i "$name" -j "$name"
    iptables -w 5 -I DOCKER-USER -o "$name" -j "$name"
fi
ip addr add "$gw/30" dev "$name"

ip link set "$name" up
ip -n "$name" link set lo up
ip -n "$name" addr add "$guest/30" dev eth0
ip -n "$name" link set eth0 up
ip -n "$name" route add default via "$gw"
trap - EXIT
