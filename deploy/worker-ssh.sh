#!/usr/bin/env bash
# 只接受经过 Rust 校验的参数。密码经匿名管道传入，首次连接后复用主连接。
set -euo pipefail
umask 077
ip=$1 port=$2 user=$3 node=$4 pool=$5 local_port=$6 ns=$7 pg=$8 redis=$9
IFS= read -r password || [[ -n $password ]]
dir=$OPENSANDBOX_STATE/runs/$ns/ssh/$node
[[ $dir =~ ^/[A-Za-z0-9_./+-]+$ && $EUID == 0 ]]
mkdir -p "$dir"
exec 8>"$dir/lock"
flock -n 8
echo preflight
region=${OPENSANDBOX_REGION:-local}
[[ $region =~ ^[a-zA-Z0-9._-]{1,64}$ ]]
command -v ssh ssh-keygen gzip tar >/dev/null
bash deploy/worker-pack.sh --check
echo login
tmp=$(mktemp -d /tmp/opensandbox-enroll.XXXXXXXX)
host=$user@$ip
ssh_base=(ssh -F none -o ConnectTimeout=12 -o ServerAliveInterval=10 -o ServerAliveCountMax=3 -o UserKnownHostsFile="$dir/hosts" -o GlobalKnownHostsFile=none -p "$port")
channel=("${ssh_base[@]}" -S "$tmp/socket" -o BatchMode=yes)
cleanup(){
  if [[ ${archive:-} =~ ^/tmp/opensandbox-worker\.[[:alnum:]]{8}$ ]];then
    "${channel[@]}" "$host" "rm -f $archive" </dev/null >/dev/null 2>&1 || :
  fi
  "${channel[@]}" -O exit "$host" >/dev/null 2>&1 || :
  rm -rf -- "$tmp"
}
trap cleanup EXIT
# 不让保活主连接继承密码。askpass 从临时命名管道取一次，主连接只持有路径。
mkfifo "$tmp/input"
printf '%s\n' '#!/bin/sh' 'cat "$(dirname "$0")/input"' >"$tmp/ask"
chmod 700 "$tmp/ask"
(timeout 20 bash -c 'cat >"$1"' _ "$tmp/input" <<<"$password") &
feed=$!
SSH_ASKPASS="$tmp/ask" SSH_ASKPASS_REQUIRE=force DISPLAY=:0 "${ssh_base[@]}" -M -S "$tmp/socket" -o StrictHostKeyChecking=accept-new -o PubkeyAuthentication=no -o NumberOfPasswordPrompts=1 -o PreferredAuthentications=password -o ControlPersist=60 -fN "$host" 8>&- </dev/null
wait "$feed"
"${channel[@]}" -O check "$host" >/dev/null
run(){ "${channel[@]}" "$host" "$@"; }
echo check
sudo_mode=none
if [[ $user != root ]]; then
  if run 'sudo -n true' </dev/null;then sudo_mode=free;else sudo_mode=pass;fi
fi
# sudo 若启用口令，先只输入口令。归档通过独立 SSH 会话传输，避免与 sudo 共用标准输入。
admin(){
  case $sudo_mode in
    none) run "bash -e -c '$1'" </dev/null ;;
    free) run "sudo -n bash -e -c '$1'" </dev/null ;;
    pass) run "sudo -S -p \"\" bash -e -c '$1'" <<<"$password" ;;
  esac
}
base=/opt/opensandbox-worker
# 禁止把管控宿主机以自己的公网地址再次接入。
machine=$(cat /etc/machine-id)
[[ $machine =~ ^[a-f0-9]{32}$ ]]
run "! grep -Fxq $machine /etc/machine-id" </dev/null
admin "source /etc/os-release; [[ \$ID == ubuntu && \$VERSION_ID == 24.04 && \$(uname -m) == x86_64 && -d /run/systemd/system && -e /sys/fs/cgroup/cgroup.controllers ]]; umask 077; if mkdir $base; then echo $node >$base/.owner; else grep -Fxq $node $base/.owner; fi" >&2
echo copy
# 接收目录由 ssh 用户独占。首次纳管须信任宿主与该账户，解包前由 root 移入专有目录。
archive=$(run 'umask 077; mktemp /tmp/opensandbox-worker.XXXXXXXX' </dev/null)
[[ $archive =~ ^/tmp/opensandbox-worker\.[[:alnum:]]{8}$ ]]
# 只在上次完整解包成功且两份镜像摘要一致时复用只读镜像。
image=$(<.cache/image)
desktop=$(cat ".cache/desktop/$image" 2>/dev/null || :)
[[ $image =~ ^[0-9a-f]{64}$ && ( -z $desktop || $desktop =~ ^[0-9a-f]{64}$ ) ]]
marker=$base/.images-$image-$desktop
if admin "test -f $marker && test -f $base/.cache/oci/$image/index.json && test -x $base/.cache/images/$image/bin/opensandbox-guest && test -s $base/.cache/oci/${desktop:-$image}/index.json && test -x $base/.cache/images/${desktop:-$image}/bin/opensandbox-guest";then
  export OPENSANDBOX_PACK_CACHED=$image-$desktop
fi
if ! bash deploy/worker-pack.sh | run "cat >$archive";then run "rm -f $archive";exit 1;fi
admin "cd $base; mv $archive payload; trap \"rm -f payload\" EXIT; tar -xzpf payload; touch $marker" >&2
unset archive
echo tunnel
key=$dir/key
permit= forward=
# 使用独立密钥，避免旧密钥的转发限制阻止新端口。只绑定远端回环。
if [[ ${OPENSANDBOX_ARTIFACT_ENDPOINT:-} =~ ^http://127[.]0[.]0[.]1:([1-9][0-9]{0,4})$ ]]; then
  forward="-R 127.0.0.1:39000:127.0.0.1:${BASH_REMATCH[1]}"
  permit=',permitlisten="127.0.0.1:39000"'
  key=$dir/key-artifacts
fi
if [[ ! -f $key ]];then ssh-keygen -q -t ed25519 -N '' -C "opensandbox-$node" -f "$key";fi
# 专用密钥不提供 Shell，仅允许指定的本机转发端口。
line="restrict,port-forwarding,command=\"/bin/false\",permitopen=\"127.0.0.1:$local_port\",permitlisten=\"127.0.0.1:35432\",permitlisten=\"127.0.0.1:36379\"${permit} $(cat "$key.pub")"
printf '%s\n' "$line" | run 'set -e; umask 077; mkdir -p ~/.ssh; read -r key; touch ~/.ssh/authorized_keys; grep -Fqx "$key" ~/.ssh/authorized_keys || printf "%s\n" "$key" >> ~/.ssh/authorized_keys'
unit=opensandbox-tunnel-$node.service
cat >"/etc/systemd/system/$unit" <<UNIT
[Unit]
Description=OpenSandbox SSH Worker $node
After=network-online.target
StartLimitIntervalSec=0
[Service]
ExecStart=/usr/bin/ssh -F none -NT -i $key -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$dir/hosts -o GlobalKnownHostsFile=none -o ExitOnForwardFailure=yes -o ConnectTimeout=12 -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -L 127.0.0.1:$local_port:127.0.0.1:$local_port -R 127.0.0.1:35432:127.0.0.1:$pg -R 127.0.0.1:36379:127.0.0.1:$redis $forward -p $port $host
Restart=always
RestartSec=4
[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "/etc/systemd/system/$unit"
systemctl daemon-reload
systemctl enable "$unit"
systemctl restart "$unit"
for i in {1..20};do
  if (exec 3<>/dev/tcp/127.0.0.1/"$local_port") 2>/dev/null;then break;fi
  sleep 1
done
(exec 3<>/dev/tcp/127.0.0.1/"$local_port") || { systemctl disable --now "$unit"; exit 1; }
echo start
admin "cd $base; bash deploy/worker-install.sh $node $pool $local_port 35432 36379 $ns $region" >&2
