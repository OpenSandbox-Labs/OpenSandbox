#!/usr/bin/env bash
set -euo pipefail
umask 077
fail() { echo "$*" >&2; exit 1; }
base=/opt/opensandbox
config=/etc/opensandbox/opensandbox.env
service=opensandbox-compose-worker.service
repo=OpenSandbox-Labs/OpenSandbox
action=${1:-install}
version=${2:-}
current=$(readlink "$base/current" || true)
valid() { [[ $1 =~ ^v[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] || fail '版本格式为 v1.1 或 v1.1.1'; }
latest() {
  local url
  url=$(curl -fsSL --retry 3 -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest")
  echo "${url##*/}"
}
case $action in
  install|upgrade|check)
    version=${version:-$(latest)}
    valid "$version"
    if [[ $action == check ]]; then
      echo "current=${current##*/} latest=$version"
      if [[ -z $current ]]; then echo '未安装'
      elif dpkg --compare-versions "${current##*/v}" lt "${version#v}"; then echo '可升级'
      else echo '无需升级'; fi
      exit 0
    fi ;;
  rollback|worker-add|admin) ;;
  *) fail '用法 opensandbox-release install|check|upgrade [vX.Y] 或 rollback|worker-add|admin' ;;
esac
[[ $EUID == 0 ]] || fail '需要 sudo'
source /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 24.04 && $(uname -m) == x86_64 && -d /run/systemd/system ]] || fail '需要 Ubuntu 24.04 amd64 和 systemd'
for controller in cpu memory pids; do grep -qw "$controller" /sys/fs/cgroup/cgroup.controllers || fail "缺少 cgroup v2 $controller"; done
mkdir -p "$base/releases" /etc/opensandbox
exec 9>"$base/manage.lock"
flock -n 9 || fail '另一个安装操作正在运行'
current=$(readlink "$base/current" || true)
export OPENSANDBOX_STATE=/var/lib/opensandbox/compose-worker
if [[ -f $config ]]; then
  set -a
  source "$config"
  set +a
fi
if [[ $action != install && -z $current ]]; then fail '请先安装'; fi
case $action in
  worker-add) shift; cd "$current"; exec bash deploy/compose/ssh.sh "$@" 9>&- ;;
  admin) cd "$current"; exec docker compose exec -T api opensandbox admin ;;
  rollback) target=$(readlink "$base/previous") || fail '没有可回滚版本' ;;
  install|upgrade)
    target="$base/releases/$version"
    if [[ -n $current && $target != "$current" ]]; then
      [[ $action == upgrade ]] || fail '已安装，请使用 upgrade'
      dpkg --compare-versions "${current##*/v}" lt "${version#v}" || fail '请选择更高版本或使用 rollback'
    fi ;;
esac

dependencies() {
  local packages=(openssh-client ca-certificates curl rsync tar gzip libssl3t64 libgcc-s1 util-linux mount iproute2 nftables dnsmasq-base umoci skopeo patchelf bubblewrap jq unzip busybox-static)
  if ! command -v docker >/dev/null; then packages+=(docker.io docker-compose-v2)
  elif ! docker compose version >/dev/null 2>&1; then
    if dpkg-query -W docker-ce-cli >/dev/null 2>&1; then packages+=(docker-compose-plugin); else packages+=(docker-compose-v2); fi
  fi
  local missing=() pkg
  for pkg in "${packages[@]}"; do
    if [[ $(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true) != installed ]]; then missing+=("$pkg"); fi
  done
  if (( ${#missing[@]} )); then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends "${missing[@]}"
  fi
  systemctl enable --now docker
}
stage() {
  local archive=opensandbox-worker-linux-amd64.tar.gz file hash image
  mkdir "$tmp/package"
  for file in "$archive" "$archive.sha256"; do
    if [[ -n ${OPENSANDBOX_RELEASE_DIR:-} ]]; then
      cp "$OPENSANDBOX_RELEASE_DIR/$file" "$tmp/$file"
    else
      curl -fsSL --retry 3 "https://github.com/$repo/releases/download/$version/$file" -o "$tmp/$file"
    fi
  done
  wait "$dep_pid"
  hash=$(awk 'NR==1 {print $1}' "$tmp/$archive.sha256")
  [[ $hash =~ ^[0-9a-f]{64}$ ]] || fail '校验和格式错误'
  printf '%s  %s\n' "$hash" "$tmp/$archive" | sha256sum -c -
  tar -xzf "$tmp/$archive" -C "$tmp/package"
  (
    cd "$tmp/package"
    test -x target/debug/opensandbox
    test -s deploy/install-release.sh
    test -s deploy/compose/worker.sh
    test -s deploy/compose/juicefs-client.sh
    test -s deploy/volumes.sh
    test -s deploy/distribution.sh
    test -s compose.yaml
    .cache/runsc --version
    digest=$(cat .cache/image)
    [[ $digest =~ ^[0-9a-f]{64}$ ]] || fail '根文件系统摘要无效'
    # 发行包中的 OCI 只供本机发布和历史迁移。Worker 验证后转换为签名文件包，安装时不生成运行根目录。
    jq -e --arg id "sha256:$digest" '.manifests[0].digest == $id' ".cache/oci/$digest/index.json" >/dev/null
    shared=/var/lib/opensandbox/oci
    mkdir -p "$shared"
    if [[ ! -d $shared/$digest ]]; then
      scratch=$(mktemp -d "$shared/.incoming.XXXXXX")
      mv ".cache/oci/$digest" "$scratch/root"
      mv "$scratch/root" "$shared/$digest"
      rmdir "$scratch"
    fi
    rm -rf .cache/oci
    ln -s "$shared" .cache/oci
    printf 'OPENSANDBOX_PREBUILT=1\nOPENSANDBOX_IMAGE=opensandbox-release:%s\n' "$version" >.env
    image=${OPENSANDBOX_RELEASE_IMAGE:-opensandboxlabs/opensandbox:$version}
    if [[ -z ${OPENSANDBOX_RELEASE_IMAGE:-} ]]; then docker pull "$image"; fi
    # 按镜像 ID 保存，避免标签漂移导致回滚时误用新镜像。
    docker image inspect --format '{{.Id}}' "$image" > .release-image
    OPENSANDBOX_IMAGE="$image" docker compose config -q
  )
  mv "$tmp/package" "$target"
}
link_release() {
  ln -s "$1" "$tmp/link"
  mv -Tf "$tmp/link" "$base/$2"
}
activate() {
  cd "$1"
  OPENSANDBOX_IMAGE=$(cat .release-image)
  export OPENSANDBOX_IMAGE
  docker image tag "$OPENSANDBOX_IMAGE" "opensandbox-release:${1##*/}"
  export OPENSANDBOX_IMAGE="opensandbox-release:${1##*/}"
  systemctl stop "$service"
  link_release "$1" current
  docker compose up -d --no-build </dev/null
  systemctl start "$service"
  for ((i=0;i<90;i++)); do
    # 已纳管的远端节点可以让 API 提前就绪，切换版本时必须单独核验本机。
    if systemctl is-active --quiet "$service" &&
      curl -fs --max-time 3 "http://127.0.0.1:${OPENSANDBOX_WORKER_PORT:-18790}/readyz" >/dev/null &&
      curl -fs --max-time 3 "http://127.0.0.1:${OPENSANDBOX_PORT:-18789}/readyz" >/dev/null; then return 0; fi
    sleep 2
  done
  fail '就绪检查失败'
}
tmp=$(mktemp -d "$base/.install.XXXXXX")
switching=0
cleanup() {
  local rc=$?
  trap - EXIT
  rm -rf "$tmp"
  if (( rc && switching )) && [[ -n $current && $current != "$target" ]]; then
    echo "切换失败，恢复 $current" >&2
    tmp=$(mktemp -d "$base/.restore.XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    activate "$current"
  fi
  exit "$rc"
}
trap cleanup EXIT
if [[ $action != rollback && ! -d $target ]]; then
  # 并行准备制品与宿主依赖，防止 apt 读取管道里尚未执行的脚本。
  dependencies </dev/null &
  dep_pid=$!
  stage
fi
test -s "$target/.release-image"
touch "$config"
mkdir -p "$OPENSANDBOX_STATE"
if [[ $action != rollback ]]; then
  # 先检查新版本需要的内核能力，失败时旧版本仍在运行。systemd 启动不继承安装进程的环境变量。
  export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-/var/lib/opensandbox/distribution}
  bash "$target/deploy/distribution.sh" publisher </dev/null
  bash "$target/deploy/volumes.sh" install </dev/null
  bash "$target/deploy/volumes.sh" xfs </dev/null
  for key in OPENSANDBOX_DISTRIBUTION_MODE OPENSANDBOX_DISTRIBUTION_DIR OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY OPENSANDBOX_DISTRIBUTION_SIGNING_KEY \
      OPENSANDBOX_XFS_ROOT OPENSANDBOX_XFS_SIZE_GIB OPENSANDBOX_JUICEFS_ROOT; do
    [[ -n ${!key:-} ]] || continue
    if ! grep -q "^$key=" "$config"; then
      [[ ${!key} =~ ^[a-zA-Z0-9_.+/-]+$ ]] || fail "$key 含有无法保存的字符"
      printf '%s=%s\n' "$key" "${!key}" >>"$config"
    fi
  done
fi
# Worker 自动挂载 JuiceFS，重启时保留为现有挂载服务的 FUSE 和 NBD 进程。
cat >"/etc/systemd/system/$service" <<UNIT
[Unit]
Description=OpenSandbox Compose worker
After=docker.service network-online.target
Requires=docker.service
RequiresMountsFor=$OPENSANDBOX_STATE
StartLimitIntervalSec=0
[Service]
WorkingDirectory=$base/current
EnvironmentFile=$config
Environment=OPENSANDBOX_STATE=$OPENSANDBOX_STATE OPENSANDBOX_PREBUILT=1 OPENSANDBOX_EXECUTOR=local
UMask=0077
LimitCORE=0
ExecStart=/bin/bash deploy/compose/worker.sh
Restart=always
RestartSec=5
KillMode=process
TimeoutStopSec=600
[Install]
WantedBy=multi-user.target
UNIT
chmod 644 "/etc/systemd/system/$service"
systemctl daemon-reload
systemctl enable "$service"
# 切换只替换程序。Compose 项目及其命名卷和宿主工作盘沿用原路径。
switching=1
activate "$target"
# 首装用短时实例校验真实挂载和执行环境，不能只依赖节点心跳。
if [[ -z $current || ! -x /usr/local/sbin/opensandbox-release ]]; then
  endpoint="http://127.0.0.1:${OPENSANDBOX_PORT:-18789}/sandboxes"
  probe() {
    local key
    key=$(docker compose exec -T api cat /state/demo.key </dev/null)
    printf 'X-API-Key: %s\n' "$key" | curl -sS --fail-with-body --max-time 45 -H @- "$@"
  }
  # 心跳先于完整准入采样就绪。只重试明确未分配实例的容量拒绝，超时和执行异常不能重放创建。
  for attempt in {1..15}; do
    if probe -H 'Content-Type: application/json' -d '{"templateID":"python","timeout":30,"autoPause":false}' "$endpoint" >"$tmp/probe.json"; then
      break
    fi
    jq -c '{code,reason,metric,message}' "$tmp/probe.json" >&2 || true
    if (( attempt == 15 )) || ! jq -e '.code == 503 and .reason == "capacity"' "$tmp/probe.json" >/dev/null; then
      # API 对租户隐藏宿主路径，首装管理员只读取当前实例的模板错误，不转储服务配置。
      invocation=$(systemctl show "$service" -p InvocationID --value)
      if [[ -n $invocation ]]; then
        journalctl --no-pager -o cat -n 80 "_SYSTEMD_INVOCATION_ID=$invocation" |
          jq -Rc 'fromjson? | .fields | select(.message=="模板准备失败") | {image,error}' >&2 || true
      fi
      fail '安装后创建沙箱失败，请检查 opensandbox-compose-worker.service 日志'
    fi
    sleep 2
  done
  sid=$(jq -er '.sandboxID' "$tmp/probe.json")
  [[ $sid =~ ^rl-[a-zA-Z0-9_-]+$ ]]
  probe -X DELETE "$endpoint/$sid" >/dev/null
fi
install -m 755 deploy/install-release.sh /usr/local/sbin/opensandbox-release
if [[ -n $current && $current != "$target" ]]; then link_release "$current" previous; fi
switching=0
echo "OpenSandbox ${target##*/} ready. sudo opensandbox-release admin"
