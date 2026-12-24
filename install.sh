#!/usr/bin/env bash
# 新装 Ubuntu 主机入口。项目名、数据库口令和会话密钥在首次启动时创建，重跑沿用。
set -euo pipefail
cd "$(dirname "$0")"
umask 077
[[ $EUID == 0 ]] || { echo "请运行 sudo bash install.sh" >&2; exit 1; }
. /etc/os-release
[[ "$ID" == ubuntu && "$VERSION_ID" == 24.04 ]] || { echo '本入口面向 Ubuntu 24.04，请在目标主机运行' >&2; exit 1; }
[[ -f /sys/fs/cgroup/cgroup.controllers ]] || { echo '需要 cgroup v2' >&2; exit 1; }
case "$(uname -m)" in
  x86_64) sha=4acc9acc76d5079515b46346a485974457b5a79893cfb01112423c89aeb5aa10 ;;
  aarch64) sha=9732d6c5e2a098d3521fca8145d826ae0aaa067ef2385ead08e6feac88fa5792 ;;
  *) echo '需要 x86_64 或 aarch64' >&2; exit 1 ;;
esac
export HOME=/root PATH=/root/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
case ${1:-} in
  single)
    [[ $(uname -m) == x86_64 && -d /run/systemd/system ]] || { echo "单机 Kubernetes 需要 x86_64 和 systemd"; exit 1; }
    export OPENSANDBOX_STATE="$PWD/.state"
    if [[ ! -f $OPENSANDBOX_STATE/single-node ]] && [[ -e $OPENSANDBOX_STATE/ack || -e $OPENSANDBOX_STATE/runs || -e /etc/kubernetes || -e /etc/rancher/k3s || -e /var/lib/rancher/k3s || -e /etc/systemd/system/k3s.service ]] ; then
      echo "检测到已有部署，请使用全新的 Ubuntu 服务器"; exit 1
    fi ;;
  local|compose-worker|"")
    [[ ! -e ${OPENSANDBOX_STATE:-$PWD/.state}/ack/runtime ]] || { echo "已有集群执行池，请先完成停机迁移，或使用原安装方式"; exit 2; }
    export OPENSANDBOX_EXECUTOR=local ;;
  ack) ;;
  *) echo "用法 sudo bash install.sh [local|compose-worker|single|ack]"; exit 2 ;;
esac
export DEBIAN_FRONTEND=noninteractive
packages=(openssh-client build-essential pkg-config libssl-dev openssl libpython3.12-dev python3.12-dev ca-certificates curl git rsync util-linux iproute2 nftables dnsmasq-base gzip tar unzip jq umoci skopeo patchelf)
if [[ ${1:-} == single ]]; then packages+=(apparmor); fi
if [[ "${OPENSANDBOX_BROWSER:-1}" = 1 && "$(uname -m)" = x86_64 ]];then
  packages+=(fonts-dejavu-core fonts-wqy-zenhei libasound2t64 libatk-bridge2.0-0t64 libcups2t64 libdrm2 libgbm1 libnss3 libpango-1.0-0 libxcomposite1 libxdamage1 libxfixes3 libxkbcommon0 libxrandr2 libx11-6 libxext6)
fi
if ! [[ -x /usr/bin/busybox ]] || ldd /usr/bin/busybox 2>/dev/null | grep -q '=>'; then packages+=(busybox-static); fi
if ! command -v docker >/dev/null; then packages+=(docker.io docker-compose-v2)
elif ! docker compose version >/dev/null 2>&1; then
  if dpkg-query -W docker-ce-cli >/dev/null 2>&1; then packages+=(docker-compose-plugin);else packages+=(docker-compose-v2);fi
fi
if ! docker buildx version >/dev/null 2>&1; then
  if dpkg-query -W docker-ce-cli >/dev/null 2>&1; then packages+=(docker-buildx-plugin);else packages+=(docker-buildx);fi
fi
missing=()
for pkg in "${packages[@]}"; do
  if [[ "$(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true)" != installed ]];then missing+=("$pkg");fi
done
if (( ${#missing[@]} )); then
  apt-get update
  apt-get install --no-install-recommends -y "${missing[@]}"
fi
if ! docker info >/dev/null 2>&1; then systemctl start docker; fi
docker compose version
mkdir -p .cache
if ! command -v rustup >/dev/null; then
  url="https://static.rust-lang.org/rustup/archive/1.29.0/$(uname -m)-unknown-linux-gnu/rustup-init"
  curl -fsSL --retry 3 "$url" -o .cache/rustup-init
  printf '%s  %s\n' "$sha" .cache/rustup-init | sha256sum -c -
  chmod 700 .cache/rustup-init
  .cache/rustup-init -y --no-modify-path --profile minimal --default-toolchain none
fi
if ! rustup run 1.99.1 rustc --version 2>/dev/null; then
  rustup toolchain install 1.99.1 --profile minimal --no-self-update
fi
if [[ ${1:-} == single ]]; then exec bash deploy/single.sh; fi
if [[ ${1:-} == ack ]]; then exec bash deploy/ack/install.sh; fi
if [[ ${1:-} == compose-worker ]]; then exec bash deploy/compose/worker.sh; fi
./opensandbox up
./opensandbox doctor
exec ./opensandbox smoke
