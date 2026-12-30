#!/usr/bin/env bash
# 宿主负责挂载，Worker 只接受真实的 XFS 和 JuiceFS，不能把空挂载点当作数据盘。
set -euo pipefail
set +x
umask 077
cd "$(dirname "$0")/.."
export LC_ALL=C
fail() { echo "$*" >&2; exit 1; }
[[ $EUID == 0 && $(uname -s) == Linux ]] || fail '卷挂载需要 Linux root'

install_tools() {
  local pkg missing=()
  for pkg in xfsprogs fuse3 kmod util-linux mount; do
    if [[ $(dpkg-query -W -f='${db:Status-Status}' "$pkg" 2>/dev/null || true) != installed ]]; then missing+=("$pkg"); fi
  done
  export DEBIAN_FRONTEND=noninteractive
  if (( ${#missing[@]} )); then
    apt-get update
    apt-get -o DPkg::Lock::Timeout=180 install -y --no-install-recommends "${missing[@]}"
  fi
  if ! modprobe -n xfs 2>/dev/null && ! grep -qw xfs /proc/filesystems; then
    apt-get -o DPkg::Lock::Timeout=180 install -y --no-install-recommends "linux-modules-extra-$(uname -r)"
  fi
  modprobe loop
  modprobe xfs
  modprobe fuse
  bash deploy/compose/juicefs-client.sh install
}
if [[ ${1:-} == install ]]; then install_tools; exit; fi

state=${OPENSANDBOX_STATE:-$PWD/.state}
[[ $state == /* && $state != / && $(realpath -m "$state") == "$state" ]] || fail '状态目录需要无符号链接的绝对路径'
mkdir -p "$state"
[[ $(stat -c '%u %a' "$state") == '0 700' ]] || fail '卷状态目录必须属于 root 且权限为 0700'
xfs=${OPENSANDBOX_XFS_ROOT:-$state/xfs}
image=$state/xfs.img
uuid=$state/xfs.uuid
jfs=${OPENSANDBOX_JUICEFS_ROOT:-$state/juicefs}
[[ $xfs == /* && $xfs != / && $jfs == /* && $jfs != / && $xfs != "$jfs" ]] || fail 'XFS 和 JuiceFS 需要不同的专用绝对路径'
# 同一状态目录的开机重挂和手工安装串行执行，不能让后台 FUSE 进程继承此锁。
exec 8<"$state"
flock 8

empty_dir() {
  [[ ! -L $1 ]] || fail "拒绝挂载到符号链接 $1"
  mkdir -p "$1"
  [[ $(stat -c '%u %a' "$1") == '0 700' && -z $(find "$1" -mindepth 1 -maxdepth 1 -print -quit) ]] ||
    fail "挂载点必须是 root 的私有空目录 $1"
}
create_image() (
  local size=${OPENSANDBOX_XFS_SIZE_GIB:-64} tmp
  [[ $size =~ ^[1-9][0-9]{0,4}$ ]] || fail 'OPENSANDBOX_XFS_SIZE_GIB 必须是 1 到 99999 的整数'
  # 只格式化刚刚独占创建的文件。热重启、半途失败或目标已存在都不能覆盖已有镜像。
  tmp=$(mktemp "$state/.xfs.XXXXXXXX")
  trap 'rm -f -- "$tmp"' EXIT
  truncate -s "${size}G" "$tmp"
  mkfs.xfs -q -m reflink=1 "$tmp"
  ln -T "$tmp" "$image"
  (set -C; blkid -p -o value -s UUID "$image" >"$uuid")
)
owned_image() {
  [[ -f $image && ! -L $image && -s $uuid && ! -L $uuid && $(stat -c '%u %a %h' "$image") == '0 600 1' &&
     $(blkid -p -o value -s UUID "$image") == "$(<"$uuid")" ]] ||
    fail 'XFS 镜像或 UUID 与本机记录不符，拒绝覆盖或重新格式化'
}
owned_loop() {
  local device
  device=$(findmnt -nro SOURCE --mountpoint "$xfs" -t xfs)
  [[ $device == /dev/loop* && $(losetup -j "$image" -n -O NAME) == "$device" ]] || fail 'XFS 挂载与本机镜像不符'
}
check_xfs() {
  local mountpoint opts quota
  [[ -d $xfs && $(realpath -e "$xfs") == "$xfs" && $(stat -c %u "$xfs") == 0 ]] || fail 'XFS 目录必须真实存在且属于 root'
  (( (8#$(stat -c %a "$xfs") & 022) == 0 )) || fail 'XFS 根目录不能允许其他用户写入'
  mountpoint=$(findmnt -nro TARGET -T "$xfs" -t xfs) || fail "未挂载 XFS：$xfs"
  opts=$(findmnt -nro OPTIONS --mountpoint "$mountpoint")
  [[ ,$opts, =~ ,(prjquota|pquota), ]] || fail 'XFS 需要开启 prjquota'
  xfs_info "$mountpoint" | grep -qw 'reflink=1' || fail 'XFS 需要开启 reflink'
  quota=$(xfs_quota -x -c 'state -p' "$mountpoint")
  grep -Eq 'Enforcement:[[:space:]]+ON' <<<"$quota" || fail 'XFS 项目配额未强制执行'
}
mount_xfs() {
  # 显式提供的外部 XFS 只检查，不修改挂载参数、目录权限和设备。
  if [[ $xfs == "$state/xfs" ]]; then
    if ! mountpoint -q "$xfs"; then
      empty_dir "$xfs"
      if [[ ! -e $image && ! -L $image && ! -e $uuid && ! -L $uuid ]]; then create_image; fi
      owned_image
      [[ -z $(losetup -j "$image") ]] || fail 'XFS 镜像已被其他 loop 设备使用'
      mount -t xfs -o loop,prjquota,nosuid,nodev "$image" "$xfs"
      owned_loop
      chmod 700 "$xfs"
    elif [[ -e $image || -e $uuid ]]; then
      owned_image
      owned_loop
    fi
  fi
  check_xfs
}
juice_id() {
  local id
  id=$(findmnt -nro ID --mountpoint "$jfs" -t fuse.juicefs) || return 1
  printf '%s:%s\n' "$(< /proc/sys/kernel/random/boot_id)" "$id"
}
check_juicefs() {
  juice_id >/dev/null && timeout 10 stat "$jfs" >/dev/null || fail "JuiceFS 未就绪：$jfs"
}
mount_juicefs() {
  local port=${OPENSANDBOX_PG_PORT:-15432} password=$state/juicefs-pg
  if ! mountpoint -q "$jfs"; then
    [[ $jfs == "$state/juicefs" ]] || fail "请预先挂载外部 JuiceFS：$jfs"
    empty_dir "$jfs"
    [[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || fail 'JuiceFS 元数据库端口无效'
    [[ -f $password && ! -L $password && $(stat -c '%u %a' "$password") == '0 600' && -s $password ]] ||
      fail '缺少 root 私有的 JuiceFS 元数据库凭据'
    # 远端只读独立数据库的密码文件。对象存储配置由发布机初始化，禁止 Worker 重新格式化。
    env -i HOME=/root PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin META_PASSWORD_FILE="$password" \
      /usr/local/bin/juicefs --no-agent mount -d --no-usage-report --no-syslog --heartbeat=1s \
      --metrics 127.0.0.1:0 --cache-dir "$state/juicefs-cache" --log "$state/juicefs.log" \
      "postgres://juicefs@127.0.0.1:$port/juicefs?sslmode=disable" "$jfs" 8>&-
    juice_id > "$state/juicefs.mount"
  fi
  check_juicefs
}
unmount_owned() {
  # 仅卸载本次开机由本脚本挂载的卷。保留数据和 UUID，拒绝强制卸载忙碌的设备。
  if [[ $jfs == "$state/juicefs" && -s $state/juicefs.mount && $(juice_id) == "$(<"$state/juicefs.mount")" ]]; then
    umount -- "$jfs"
    rm -- "$state/juicefs.mount"
  fi
  if [[ $xfs == "$state/xfs" && -e $uuid ]] && mountpoint -q "$xfs"; then
    owned_image
    owned_loop
    umount -- "$xfs"
  fi
}
case ${1:-} in
  xfs) mount_xfs ;;
  mount) mount_xfs; mount_juicefs ;;
  check)
    check_xfs
    if [[ -n ${OPENSANDBOX_JUICEFS_ROOT:-} ]]; then check_juicefs; fi ;;
  worker)
    mount_xfs
    if [[ -n ${OPENSANDBOX_JUICEFS_ROOT:-} ]]; then mount_juicefs; fi
    exec 8>&-
    exec target/debug/opensandbox worker --systemd ;;
  unmount) unmount_owned ;;
  *) fail '用法 volumes.sh install|xfs|mount|check|worker|unmount' ;;
esac
