#!/usr/bin/env bash
# 在独立的 Ubuntu 启动盘里部署。外层只提供 QEMU 和 SSH 转发，不向虚拟机传宿主的凭据、状态或 Docker socket。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
dir="$PWD/.cache/clean-vm"
mkdir -p "$dir/machine"
if [[ ! -f "$dir/id" ]];then openssl rand -hex 6 >"$dir/id";fi
id=$(cat "$dir/id")
[[ "$id" =~ ^[a-f0-9]{12}$ ]]
name="opensandbox-ubuntu-$id"
ssh_args=(-oProxyCommand="$PWD/tests/ubuntu-ssh.sh" -p 19922 -i "$dir/key" -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$dir/known_hosts" -o ConnectTimeout=45 -o BatchMode=yes -o ServerAliveInterval=20 -o ServerAliveCountMax=15)
remote(){ ssh "${ssh_args[@]}" ubuntu@127.0.0.1 "$@"; }
case "${1:-status}" in
  start)
    [[ "$(uname -m)" = x86_64 && -r /usr/share/keyrings/ubuntu-cloudimage-keyring.gpg ]]
    cd "$dir"
    url=https://cloud-images.ubuntu.com/noble/current
    for f in SHA256SUMS SHA256SUMS.gpg;do
      [[ -s "$f" ]] || curl -fsSL --retry 3 --max-time 90 "$url/$f" -o "$f"
    done
    gpgv --keyring /usr/share/keyrings/ubuntu-cloudimage-keyring.gpg SHA256SUMS.gpg SHA256SUMS
    if [[ ! -s noble.img ]];then
      curl -fsSL --retry 3 --max-time 1200 "$url/noble-server-cloudimg-amd64.img" -o image.part
      mv image.part noble.img
    fi
    grep 'noble-server-cloudimg-amd64.img$' SHA256SUMS|sed 's/noble-server-cloudimg-amd64.img/noble.img/' |sha256sum -c -
    if [[ ! -f key ]];then ssh-keygen -t ed25519 -N '' -q -C "$name" -f key;fi
    printf 'instance-id: %s\nlocal-hostname: %s\n' "$id" "$name" > machine/meta-data
    printf '#cloud-config\nssh_pwauth: false\nssh_authorized_keys:\n  - %s\n' "$(cat key.pub)" > machine/user-data
    # 用未提权的 Docker 容器隔离模拟器，TCG 允许测试机器没有 KVM 设备。
    docker run -d --name "$name" --cpus 3 --memory 7168m --pids-limit 512 --label opensandbox.ubuntu="$id" \
      -v "$dir/machine:/vm" -v "$dir/noble.img:/base.img:ro" \
      ubuntu@sha256:4fbb8e6a8395de5a7550b33509421a2bafbc0aab6c06ba2cef9ebffbc7092d90 \
      bash -ec '
        export DEBIAN_FRONTEND=noninteractive
        apt-get -o Acquire::Retries=2 update
        apt-get install --no-install-recommends -y qemu-system-x86 qemu-utils cloud-image-utils genisoimage
        cd /vm
        test -e root.qcow2 || qemu-img create -f qcow2 -F qcow2 -b /base.img root.qcow2 36G
        test -e seed.iso || cloud-localds seed.iso user-data meta-data
        exec qemu-system-x86_64 -machine q35,accel=tcg -cpu max -smp 3 -m 4608 -no-reboot -nographic \
          -drive file=root.qcow2,format=qcow2,if=virtio,cache=writeback \
          -drive file=seed.iso,format=raw,if=virtio,readonly=on \
          -netdev user,id=usernet,hostfwd=tcp:127.0.0.1:9922-:22 -device virtio-net-pci,netdev=usernet \
          -device virtio-rng-pci -monitor none -serial file:/vm/console.log'
    ;;
  install)
    remote 'cloud-init status --wait && uname -m && lsb_release -ds && mkdir -p ~/opensandbox && (command -v rsync || (sudo apt-get update && sudo apt-get install -y rsync))'
    rsync -rltz --exclude='.state' --exclude='.cache' --exclude='target' --exclude='node_modules' --exclude='__pycache__' --exclude='.pytest_cache' --exclude='.env' \
      -e "ssh ${ssh_args[*]}" ./ ubuntu@127.0.0.1:opensandbox/
    remote 'cd ~/opensandbox && sudo env CARGO_BUILD_JOBS=1 bash install.sh && sudo ./opensandbox status && sudo ./opensandbox demo'
    ;;
  demo) remote 'cd ~/opensandbox && sudo ./opensandbox demo' ;;
  status) docker inspect --format '{{.State.Status}}' "$name"; remote 'cloud-init status; df -h /' ;;
  stop)
    [[ "$(docker inspect --format '{{index .Config.Labels "opensandbox.ubuntu"}}' "$name")" == "$id" ]]
    remote 'sudo poweroff' || true
    docker stop --time 40 "$name" >/dev/null
    docker rm "$name" >/dev/null
    ;;
  *) exit 2 ;;
esac
