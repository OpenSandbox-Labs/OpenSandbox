#!/usr/bin/env bash
# 只管理当前安装的三个前台进程。数据库、监控和其他部署保持原有生命周期。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
root=$(pwd -P)
state=${OPENSANDBOX_STATE:?请使用 ./opensandbox systemd}
scope=${OPENSANDBOX_NAMESPACE:-opensandbox}
fail() { echo "$*" >&2; exit 1; }
[[ $EUID == 0 && -d /run/systemd/system ]] || fail '需要以 root 在 systemd 主机上运行'
[[ $scope =~ ^opensandbox[a-z0-9_]{0,31}$ && $(stat -c '%u %a' "$state") == '0 700' ]] || fail '请检查状态目录和命名空间'
[[ $root =~ ^/[A-Za-z0-9_./+-]+$ && $state =~ ^/[A-Za-z0-9_./+-]+$ ]] || fail '托管安装目录和状态目录须使用不含空格的普通绝对路径'
run="$state/runs/$scope"
private="$run/systemd"
bin="$root/target/debug/opensandbox"
if [[ $scope == opensandbox_test_* ]]; then
  # 验收只能写临时单元，禁止创建开机自启链接。
  [[ $scope =~ ^opensandbox_test_[a-f0-9]{12}$ ]] || fail '请使用随机验收命名空间'
  dir=/run/systemd/system
  prefix="opensandbox-test-${scope#opensandbox_test_}"
else
  dir=/etc/systemd/system
  prefix="opensandbox-$(printf %s "$run" | sha256sum | cut -c1-12)"
fi
units=("$prefix-worker.service" "$prefix-exporter.service" "$prefix-api.service")
mkdir -p "$run"
# 与 Rust 手动命令共享文件锁，避免在切换窗口内启动两套进程。
exec 9>"$run/manage.lock"
flock 9
ctl() { systemctl --system --no-pager "$@"; }
verify() {
  local unit
  [[ -f $private/owner && $(<"$private/owner") == "$root" ]] || fail '当前目录未安装这些单元'
  for unit in "${units[@]}"; do
    [[ ! -L $dir/$unit && $(ctl show "$unit" -p FragmentPath --value) == "$dir/$unit" ]] &&
      cmp -s "$private/$unit" "$dir/$unit" || fail "$unit 已被替换，未操作该服务"
  done
}

environment() {
  local key value
  export OPENSANDBOX_STATE="$state" OPENSANDBOX_NAMESPACE="$scope" OPENSANDBOX_NODE="${OPENSANDBOX_NODE:-node-local}"
  export OPENSANDBOX_PORT="${OPENSANDBOX_PORT:-18789}" OPENSANDBOX_WORKER_PORT="${OPENSANDBOX_WORKER_PORT:-18790}"
  export OPENSANDBOX_TLS_PORT="${OPENSANDBOX_TLS_PORT:-18443}" OPENSANDBOX_EXPORTER_PORT="${OPENSANDBOX_EXPORTER_PORT:-19101}"
  [[ $OPENSANDBOX_NODE =~ ^[a-zA-Z0-9_-]{1,80}$ ]] || fail '节点名无效'
  for key in OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_TLS_PORT OPENSANDBOX_EXPORTER_PORT OPENSANDBOX_PG_PORT OPENSANDBOX_REDIS_PORT; do
    [[ ${!key+x} ]] || continue
    value=${!key}
    if [[ $key == OPENSANDBOX_TLS_PORT && $value == 0 ]]; then continue; fi
    [[ $value =~ ^[1-9][0-9]{0,4}$ && $value -le 65535 ]] || fail "$key 无效"
  done
}
save_environment() {
  local key value
  # 仅持久化明确支持的运行参数。数据库 URL 只能进入 root 私有文件，不进入单元或命令行。
  for key in OPENSANDBOX_STATE OPENSANDBOX_NAMESPACE OPENSANDBOX_NODE OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_TLS_PORT OPENSANDBOX_TLS_PUBLIC_PORT \
      OPENSANDBOX_EXPORTER_PORT OPENSANDBOX_PG_PORT OPENSANDBOX_REDIS_PORT OPENSANDBOX_WITH_MONITOR OPENSANDBOX_ONCALL_PORT OPENSANDBOX_OTLP_PORT \
      OPENSANDBOX_EXECUTOR OPENSANDBOX_REGION \
      OPENSANDBOX_XFS_ROOT OPENSANDBOX_XFS_SIZE_GIB OPENSANDBOX_JUICEFS_ROOT \
      OPENSANDBOX_DISTRIBUTION_MODE OPENSANDBOX_DISTRIBUTION_DIR OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY OPENSANDBOX_DISTRIBUTION_SIGNING_KEY \
      OPENSANDBOX_REMOTE_WORKER OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_ARTIFACT_BUCKET OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT \
      OPENSANDBOX_LINK_MBPS OPENSANDBOX_DISTRIBUTION_ZONE OPENSANDBOX_DRAGONFLY_PROXY \
      OPENSANDBOX_COMMAND_PRECONNECT OPENSANDBOX_RUNSC_CONTROL OPENSANDBOX_LAZY_RESTORE \
      OPENSANDBOX_ESCALATE_SECONDS OPENSANDBOX_VPC_CIDRS OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL; do
    [[ ${!key+x} ]] || continue
    value=${!key}
    [[ $value != *$'\n'* && $value != *$'\r'* && $value != *"'"* ]] || fail "$key 含有无法保存的字符"
    case $key in
      OPENSANDBOX_PORT|OPENSANDBOX_WORKER_PORT|OPENSANDBOX_EXPORTER_PORT|OPENSANDBOX_NODE|OPENSANDBOX_WITH_MONITOR|OPENSANDBOX_DISTRIBUTION_MODE|OPENSANDBOX_DISTRIBUTION_DIR|OPENSANDBOX_XFS_ROOT|OPENSANDBOX_JUICEFS_ROOT) printf '%s=%s\n' "$key" "$value" ;;
      *) printf "%s='%s'\n" "$key" "$value" ;;
    esac
  done
}
unit_file() {
  local role=$1 port=$2 after=$3 kill_mode=mixed command="$bin $1 --systemd"
  if [[ $role == worker ]]; then
    # 在主启动进程中重挂卷，避免 systemd 在 ExecStartPre 退出时清理 FUSE 子进程。
    command="/bin/bash deploy/volumes.sh worker"
    if [[ ${OPENSANDBOX_DISTRIBUTION_MODE:-lazy} == lazy || -n ${OPENSANDBOX_JUICEFS_ROOT:-} ]]; then kill_mode=process; fi
  fi
  cat <<EOF
# OpenSandbox $root $scope
[Unit]
Description=OpenSandbox $role ($scope)
After=network.target docker.service $after
RequiresMountsFor=$root $state
StartLimitIntervalSec=0

[Service]
Type=exec
WorkingDirectory=$root
EnvironmentFile=$private/env
Environment=TMPDIR=$root/.cache
UMask=0077
LimitCORE=0
ExecStart=$command
ExecStartPost=/usr/bin/curl --silent --fail --noproxy * --max-time 2 --retry 60 --retry-all-errors --retry-delay 1 -o /dev/null http://127.0.0.1:$port/readyz
Restart=always
RestartSec=3
TimeoutStartSec=120
KillMode=$kill_mode
TimeoutStopSec=600

[Install]
WantedBy=multi-user.target
EOF
}

forget_units() {
  local unit
  ctl stop "${units[@]}"
  if [[ $dir == /etc/* ]]; then ctl disable --no-reload "${units[@]}"; fi
  # 正常退出的临时单元可能已经被管理器卸载，只清除本部署仍处于失败态的单元。
  for unit in "${units[@]}"; do
    if ctl is-failed --quiet "$unit"; then ctl reset-failed "$unit"; fi
  done
}
remove_files() {
  local unit changed=0
  for unit in "${units[@]}"; do
    if [[ ! -L $dir/$unit ]] && cmp -s "$private/$unit" "$dir/$unit"; then
      rm -- "$dir/$unit"
      changed=1
    fi
    rm -f -- "$private/$unit"
  done
  if (( changed )); then ctl daemon-reload; fi
  rm -f -- "$private/owner" "$private/env"
  rmdir "$private"
}
rollback() {
  local result=$?
  trap - EXIT
  if [[ $started == 1 ]]; then
    verify
    forget_units
  fi
  remove_files
  exit "$result"
}
install_units() {
  local unit file
  [[ -x $bin && -s .cache/image ]] || fail '请先完成 ./opensandbox build 和数据库初始化'
  for file in "$root" "$root/target" "$root/target/debug" "$bin" "$root/.cache" "$root/deploy" "$root/deploy/volumes.sh"; do
    [[ $(stat -c %u "$file") == 0 && ! -L $file ]] && (( (8#$(stat -c %a "$file") & 022) == 0 )) ||
      fail "托管目录和程序须归 root 且其他用户不可写，请检查 $file"
  done
  environment
  bash deploy/distribution.sh init
  bash deploy/volumes.sh xfs
  "$bin" systemd-check
  for unit in "${units[@]}"; do
    [[ ! -e $dir/$unit && ! -L $dir/$unit && $(ctl show "$unit" -p LoadState --value) == not-found ]] ||
      fail "$unit 已存在，未覆盖"
  done
  mkdir "$private"
  started=0
  trap rollback EXIT
  printf '%s\n' "$root" > "$private/owner"
  save_environment > "$private/env"
  unit_file worker "$OPENSANDBOX_WORKER_PORT" '' > "$private/${units[0]}"
  unit_file exporter "$OPENSANDBOX_EXPORTER_PORT" "${units[0]}" > "$private/${units[1]}"
  unit_file serve "$OPENSANDBOX_PORT" "${units[0]} ${units[1]}" > "$private/${units[2]}"
  for unit in "${units[@]}"; do
    (set -C; cat "$private/$unit" > "$dir/$unit")
    chmod 0644 "$dir/$unit"
  done
  ctl daemon-reload
  verify
  started=1
  ctl start "${units[@]}"
  if [[ $dir == /etc/* ]]; then ctl enable --no-reload "${units[@]}"; fi
  trap - EXIT
  echo "已托管 ${units[*]}"
}
case "${1:-status}" in
  install)
    if [[ -e $private ]]; then verify; ctl start "${units[@]}"; else install_units; fi ;;
  status) verify; ctl show "${units[@]}" -p Id -p ActiveState -p SubState -p MainPID -p NRestarts -p Result ;;
  start|stop|restart) verify; ctl "$1" "${units[@]}" ;;
  uninstall)
    if [[ ! -e $private ]]; then echo '当前命名空间未托管'; exit 0; fi
    verify
    forget_units
    remove_files
    echo '已解除托管，保留数据和凭据' ;;
  *) fail '用法  ./opensandbox systemd install|status|start|stop|restart|uninstall' ;;
esac
