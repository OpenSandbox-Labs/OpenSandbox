#!/usr/bin/env bash
# Linux root。完整包在挂载前验签并核对内容，首次读取仍经 dm-verity 校验。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux && $EUID == 0 ]] || exit 77
runsc=${RUNSC:-.cache/runsc}
[[ -x $runsc ]] || runsc=$(command -v runsc)
runsc=$(realpath "$runsc")
bin=$PWD/target/debug/opensandbox
cleanup_script=$PWD/tests/worker-clean.sh
tmp=$(mktemp -d "$PWD/.cache/empty-worker.XXXXXXXX")
export OPENSANDBOX_STATE="$tmp/.state" OPENSANDBOX_NAMESPACE=opensandbox_test_$(openssl rand -hex 6)
export OPENSANDBOX_DISTRIBUTION_DIR="$tmp/.state/distribution" OPENSANDBOX_DISTRIBUTION_MODE=local
export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY="$tmp/.state/distribution.pub" OPENSANDBOX_REMOTE_WORKER=1
unset OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_DISTRIBUTION_SIGNING_KEY OPENSANDBOX_CONFIG_DIR
cd "$tmp"
r() { "$runsc" --root="$tmp/runsc" --platform=systrap --network=none --gofer-network-namespace=new --directfs=false --dcache=0 --overlay2=none --ignore-cgroups "$@"; }
cleanup() {
  r delete --force lazy-probe >/dev/null 2>&1 || true
  bash "$cleanup_script"
  rm -rf --one-file-system -- "$tmp"
}
trap cleanup EXIT
mkdir -p .cache .state publisher/.cache/oci data/{bin,proc,dev,tmp} bundle
umoci init --layout layout
umoci new --image layout:runtime
dd if=/dev/urandom of=data/cold bs=1M count=32 status=none
echo hello >data/hot
cp -L /bin/cat data/bin/cat
while read -r lib; do
  cp -L --parents "$lib" data
done < <(ldd /bin/cat | awk '{for(i=1;i<=NF;i++) if ($i ~ /^\//) print $i}')
chmod -R a+rX data
tar -C data -cf - . | umoci raw add-layer --image layout:runtime /dev/stdin
id=$(jq -er '.manifests[0].digest | split(":")[1]' layout/index.json)
[[ $id =~ ^[a-f0-9]{64}$ ]]
echo "$id" >.cache/image
mv layout "publisher/.cache/oci/$id"
# 只允许一次性发布机接触构建源和私钥，随后在断网、无 OCI 的 Worker 上挂载。
openssl genpkey -algorithm ED25519 -out publisher/key
openssl pkey -in publisher/key -pubout -out "$OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY"
dir=$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public
(
  cd publisher
  export OPENSANDBOX_REMOTE_WORKER=0 OPENSANDBOX_DISTRIBUTION_SIGNING_KEY=$PWD/key
  "$bin" distribution migrate public "$id" >/dev/null
  "$bin" distribution mount public "$id" >/dev/null
  # 模拟发布机换盘后只有签名包和挂载，索引没有随源站下发。新版本应只打包新增文件。
  rm -rf "$dir/indexes"
  echo change >extra
  tar -cf - extra | umoci raw add-layer --image ".cache/oci/$id:runtime" /dev/stdin
  next=$(jq -er '.manifests[0].digest | split(":")[1]' ".cache/oci/$id/index.json")
  mv ".cache/oci/$id" ".cache/oci/$next"
  "$bin" distribution migrate public "$next" >/dev/null
  "$bin" distribution verify-packs public "$id" >base.json
  "$bin" distribution verify-packs public "$next" |
    jq -e --slurpfile base base.json '(.packs|length)==2 and any(.packs[]; .id==$base[0].packs[0].id)' >/dev/null
)
bash "$cleanup_script"
rm -rf publisher
root=$dir/roots/$id
manifest=$(RUST_LOG=off "$bin" distribution verify-packs public "$id")
pack=$(jq -er 'select((.packs|length)==1) | .packs[0].id' <<<"$manifest")
image=$dir/packs/$pack.erofs
total=$(stat -c %s "$image")
cat >bundle/config.json <<JSON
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
for ((i=1; i<=rounds; i++)); do
  start=$(date +%s%N)
  RUST_LOG=off "$bin" distribution mount public "$id" >/dev/null
  mount_ns=$(( $(date +%s%N) - start ))
  # 最后一轮在验签挂载后只破坏本测试的未读冷块，不能因预先整包校验失败而跳过读时校验。
  if (( i == rounds )); then
    dd if=/dev/zero of="$image" bs=4096 seek=4096 count=1 conv=notrunc,fdatasync status=none
  fi
  # 计时包含验签挂载和首条命令，排除测试主动注入损坏及其刷盘耗时。
  start=$(date +%s%N)
  r run --bundle="$tmp/bundle" lazy-probe >out
  elapsed=$(( (mount_ns + $(date +%s%N) - start) / 1000000 ))
  cmp out data/hot
  findmnt -n --mountpoint "$root" -t overlay -O ro >/dev/null
  [[ -f $root/cold && ! -e .cache/oci && ! -e .cache/images && ! -e $dir/devices/$pack/nbd && ! -e $dir/devices/$pack/bitmap ]]
  dev=$(findmnt -n --mountpoint "$dir/mounts/$pack" -t erofs -O ro -o MAJ:MIN | awk '{print $1}')
  # 设备计数只含内核挂载和实际读取，不含挂载前对完整包的校验，也不是网络流量。
  read_bytes=$(awk '{print $3*512}' "/sys/dev/block/$dev/stat")
  (( read_bytes > 0 && read_bytes < total ))
  echo "local round=$i first_command_ms=$elapsed read_bytes=$read_bytes image_bytes=$total"
  echo "$elapsed" >>times
  if (( i < rounds )); then bash "$cleanup_script"; fi
done
if cat "$root/cold" >/dev/null; then echo '损坏块未被拒绝' >&2; exit 1; fi
device=$(findmnt -n --mountpoint "$dir/mounts/$pack" -o SOURCE | awk '{print $1}')
[[ $(dmsetup status "$device" | awk '{print $3, $4}') == 'verity C' ]]
sort -n times | awk '{t[NR]=$1} END {
  print "PASS local gVisor 签名视图、热文件读取和冷块损坏拒绝 n=" NR,"p50_ms=" t[int((NR*50+99)/100)],"p99_ms=" t[int((NR*99+99)/100)]
}'
