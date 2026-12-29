#!/usr/bin/env bash
# 在隔离签名机上复制一个实际清单、校验树及数据包，绝不对运行中使用的文件注入故障。
set -euo pipefail
umask 077
[[ $EUID == 0 && ${OPENSANDBOX_DISTRIBUTION_TEST:-} == disposable && ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
bin=${1:?binary}
image=${2:?signed public image digest}
[[ $image =~ ^[0-9a-f]{64}$ ]]
src=${OPENSANDBOX_DISTRIBUTION_DIR:?}/scoped/public
work=$(mktemp -d)
name=osb-verify-test-$(openssl rand -hex 6)
cleanup(){
  if [[ -b /dev/mapper/$name ]]; then dmsetup remove --retry "$name"; fi
  for dev in "${data:-}" "${tree:-}"; do [[ -z $dev ]] || losetup -d "$dev"; done
  rm -rf -- "$work"
}
trap cleanup EXIT
dir=$work/scoped/public
mkdir -p "$dir"/{manifests,metadata,verity}
index=$dir/manifests/$image.json
cp --reflink=auto "$src/manifests/$image.json" "$index"
metadata=$(jq -er .manifest.metadata "$index")
cp --reflink=auto "$src/metadata/$metadata.cfs" "$dir/metadata/"
while IFS= read -r id; do cp --reflink=auto "$src/verity/$id.verity" "$dir/verity/"; done < <(jq -r '.manifest.packs[].verity' "$index")
verify(){ OPENSANDBOX_DISTRIBUTION_DIR="$work" "$bin" distribution verify public "$image" >/dev/null; }
verify
read -r id hash root bytes < <(jq -r '.manifest.packs|min_by(.bytes)|[.id,.verity,.root,.bytes]|@tsv' "$index")
((bytes>65536 && bytes<=1073741824))
file=$dir/verity/$hash.verity
jq '.manifest.logical_bytes+=1' "$index" >"$work/changed";mv "$work/changed" "$index"
if verify 2>"$work/error"; then exit 1; fi
cp "$src/manifests/$image.json" "$index"
truncate -s 4095 "$file"
if verify 2>"$work/error"; then exit 1; fi
cp "$src/verity/$hash.verity" "$file"
verify
echo "PASS 验签拒绝被替换的清单字段，引用校验拒绝截断的树，恢复后验证通过"
cp --reflink=auto "$src/packs/$id.erofs" "$work/pack"
[[ $(sha256sum "$work/pack"|cut -c1-64) == "$id" ]]
data=$(losetup --read-only --show --find "$work/pack")
tree=$(losetup --read-only --show --find "$file")
dmsetup create "$name" --readonly --table "0 $((bytes/512)) verity 1 $data $tree 4096 4096 $((bytes/4096)) 0 sha256 $root -"
block(){ dd if="/dev/mapper/$name" iflag=direct bs=4096 skip="$1" count=1 status=none of=/dev/null; }
block 0
# 改写私有副本内四个互不相邻且未通过映射读出的块，每块恰好翻转一位。
for offset in 2 $((bytes/8192)) $((bytes/4096-5)) $((bytes/4096-1));do
  n=$(od -An -tu1 -j $((offset*4096)) -N1 "$work/pack")
  printf "\\$(printf '%03o' "$((n ^ 1))")" | dd of="$work/pack" bs=1 seek=$((offset*4096)) conv=notrunc,fdatasync status=none
  if block "$offset" 2>"$work/error"; then echo "corruption accepted: $offset" >&2;exit 1;fi
  [[ $(dmsetup status "$name"|awk '{print $4}') == C ]]
done
block 1
echo "PASS Linux dm-verity 拒绝 4/4 损坏块，未损坏相邻块可读"
