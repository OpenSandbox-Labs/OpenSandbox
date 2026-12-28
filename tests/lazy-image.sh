#!/usr/bin/env bash
# Linux root，需 loop、dm-verity、SquashFS、EROFS、umoci、jq、squashfs-tools、erofs-utils、cryptsetup-bin 和 runsc。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $EUID == 0 ]] || exit 77
runsc=${RUNSC:-.cache/runsc}
[[ -x $runsc ]] || runsc=$(command -v runsc)
tmp=$(mktemp -d)
export LAZY_TEST_CACHE="$tmp/worker" OPENSANDBOX_LAZY_DIR="$tmp/share"
mkdir -p "$tmp/cache/oci" "$tmp/data"/{bin,proc,dev,tmp} "$LAZY_TEST_CACHE"/{images,lazy-pins} "$tmp/bundle"
r() { "$runsc" --root="$tmp/state" --platform=systrap --network=none --gofer-network-namespace=new --directfs=false --dcache=0 --overlay2=none --ignore-cgroups "$@"; }
cleanup() {
  r delete --force lazy-probe >/dev/null 2>&1 || true
  if [[ -n ${root:-} ]] && mountpoint -q "$root"; then umount "$root"; fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
umoci init --layout "$tmp/layout"
umoci new --image "$tmp/layout:runtime"
dd if=/dev/urandom of="$tmp/data/cold" bs=1M count=32 status=none
echo hello > "$tmp/data/hot"
# 从本机复制 cat 及动态库，客体执行不依赖外部镜像或网络。
cp -L /bin/cat "$tmp/data/bin/cat"
while read -r lib; do
  cp -L --parents "$lib" "$tmp/data"
done < <(ldd /bin/cat | awk '{for(i=1;i<=NF;i++) if ($i ~ /^\//) print $i}')
# Worker 常用 umask 077。只把临时镜像里的测试程序和数据开放给非特权 Guest，
# 保持宿主临时目录私有，避免把执行权限错误误判为按需读取失败。
chmod -R a+rX "$tmp/data"
tar -C "$tmp/data" -cf - . | umoci raw add-layer --image "$tmp/layout:runtime" /dev/stdin
id=$(jq -er '.manifests[0].digest | split(":")[1]' "$tmp/layout/index.json")
export LAZY_TEST_IMAGE="$id"
mv "$tmp/layout" "$tmp/cache/oci/$id"
root="$LAZY_TEST_CACHE/images/$id"
cat >"$tmp/bundle/config.json" <<JSON
{
  "ociVersion":"1.0.2","root":{"path":"$root","readonly":true},"hostname":"lazy-probe",
  "process":{"terminal":false,"user":{"uid":1000,"gid":1000},"args":["/bin/cat","/hot"],
    "cwd":"/","noNewPrivileges":true,"capabilities":{}},
  "mounts":[{"destination":"/proc","type":"proc","source":"proc"}],
  "linux":{"namespaces":[{"type":"pid"},{"type":"mount"},{"type":"ipc"},{"type":"uts"},{"type":"network"}]}
}
JSON
rounds=${LAZY_ROUNDS:-3}
[[ $rounds =~ ^[1-9][0-9]*$ ]]
# 编译和发布不计入冷挂载到首条命令的时间。每轮新建设备，宿主页缓存保留。
fixture=$(cargo test --locked --bin opensandbox --no-run --message-format=json |
  jq -er 'select(.reason=="compiler-artifact" and .target.name=="opensandbox" and .profile.test and .executable) | .executable')
for fs in squashfs erofs; do
  if [[ $fs == squashfs ]]; then
    bash deploy/lazy-image.sh "$tmp/cache" "$id" "$OPENSANDBOX_LAZY_DIR"
    file=root.sqfs
    prefix=
  else
    bash deploy/lazy-image.sh "$tmp/cache" "$id" "$OPENSANDBOX_LAZY_DIR" erofs
    file=root.erofs
    prefix=erofs:
  fi
  cp "$tmp/cache/lazy-pins/$id" "$LAZY_TEST_CACHE/lazy-pins/"
  pin=$(cat "$LAZY_TEST_CACHE/lazy-pins/$id")
  [[ $pin =~ ^${prefix}[a-f0-9]{64}$ ]]
  image="$OPENSANDBOX_LAZY_DIR/${pin#"$prefix"}/$file"
  # 损坏随机冷文件中间的数据块。挂载与热命令不得依赖这个块。
  dd if=/dev/zero of="$image" bs=4096 seek=4096 count=1 conv=notrunc status=none
  total=$(stat -c %s "$image")
  for ((i=1; i<=rounds; i++)); do
    start=$(date +%s%N)
    "$fixture" lazy::tests::mount_fixture --ignored
    r run --bundle="$tmp/bundle" "lazy-probe" >"$tmp/out"
    elapsed=$(( ($(date +%s%N) - start) / 1000000 ))
    cmp "$tmp/out" "$tmp/data/hot"
    [[ $(findmnt -n -M "$root" -o FSTYPE) == "$fs" ]]
    [[ -f "$root/cold" && ! -e "$LAZY_TEST_CACHE/oci" ]]
    # 新建 dm 设备累计读取扇区包含挂载和首条命令，不等同于跨机网络流量。
    dev=$(findmnt -n -M "$root" -o MAJ:MIN | tr -d "[:space:]")
    read_bytes=$(awk '{print $3*512}' "/sys/dev/block/$dev/stat")
    (( read_bytes > 0 && read_bytes < total ))
    echo "$fs round=$i first_command_ms=$elapsed read_bytes=$read_bytes image_bytes=$total"
    echo "$elapsed" >>"$tmp/$fs.ms"
    if (( i < rounds )); then umount "$root"; fi
  done
  if cat "$root/cold" >/dev/null; then echo '损坏块未被拒绝' >&2; exit 1; fi
  umount "$root"
  sort -n "$tmp/$fs.ms" | awk -v fs="$fs" '{t[NR]=$1} END {
    print "PASS",fs,"gVisor cold_corruption=rejected n=" NR,"p50_ms=" t[int((NR*50+99)/100)],"p99_ms=" t[int((NR*99+99)/100)]
  }'
done
echo 'PASS SquashFS 和 EROFS 按需挂载，热文件内容正确，损坏冷块首次读取被拒绝'
