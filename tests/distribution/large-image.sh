#!/usr/bin/env bash
# Linux，在已有 .cache/image 的工作目录执行。参数为 MiB，默认 10 GiB。
# stdout 只有新清单摘要。解包后 /cold.bin 第 n MiB 的前 32 字节
# 等于 printf 'opensandbox-cold:%s' "$n" | sha256sum 对应的二进制摘要（n 从 0 开始）。
set -euo pipefail
mib=${1:-10240}
[[ $# -le 1 && $mib =~ ^[1-9][0-9]{0,5}$ ]] || { echo '用法：large-image.sh [MiB]' >&2; exit 2; }
for tool in node umoci jq tar sha256sum; do command -v "$tool" >/dev/null; done
base=$(<.cache/image)
[[ $base =~ ^[a-f0-9]{64}$ ]]
src=.cache/oci/$base
digest() {
  jq -er 'select((.manifests|length)==1) | .manifests[0] |
    select(.annotations["org.opencontainers.image.ref.name"]=="runtime") |
    .digest | capture("^sha256:(?<id>[0-9a-f]{64})$").id' "$1/index.json"
}
[[ $(digest "$src") == "$base" ]]
tmp=$(mktemp -d .cache/oci/.cold.XXXXXXXX)
trap 'rm -rf -- "$tmp"' EXIT
layout=$tmp/layout
mkdir "$layout"
# 独立索引可以安全更新。内容寻址的只读 blob 使用同一文件系统的硬链接，
# 删除任一布局不会使另一布局失效，也不复制原镜像层。
cp "$src"/{oci-layout,index.json} "$layout/"
cp -al "$src/blobs" "$layout/"
# 每 MiB 写满 64 份 16 KiB 确定性伪随机数据，单独标记块序号。
# 不用 truncate、稀疏归档或零块模拟冷读。重复数据只用于缩小 OCI 传输量。
node - "$tmp/cold.bin" "$mib" <<'JS'
const fs = require('node:fs')
const {createHash} = require('node:crypto')
const hash = s => createHash('sha256').update(s).digest()
const pattern = Buffer.concat(Array.from({length:512}, (_, i) => hash('opensandbox-pattern:'+i)))
const block = Buffer.alloc(1<<20, pattern)
const fd = fs.openSync(process.argv[2], 'wx', 0o644)
for (let i=0; i<Number(process.argv[3]); ++i) {
  hash('opensandbox-cold:'+i).copy(block)
  fs.writeFileSync(fd, block)
}
fs.closeSync(fd)
JS
[[ $(stat -c %s "$tmp/cold.bin") == $((mib*1048576)) ]]
# PAX 支持超过 8 GiB 的单文件；去掉主机时间和进程号，保证清单可重复生成。
tar --format=posix --pax-option='exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime' \
  --mtime=@946684800 --owner=0 --group=0 --numeric-owner --mode=0644 \
  -C "$tmp" -cf - cold.bin |
  umoci raw add-layer --history.created 1970-01-01T00:00:00Z --image "$layout:runtime" /dev/stdin >&2
umoci gc --layout "$layout" >&2
id=$(digest "$layout")
[[ $id != "$base" ]]
blob="$layout/blobs/sha256/$id"
[[ $(sha256sum "$blob" | cut -d' ' -f1) == "$id" ]]
jq -e --slurpfile old "$src/blobs/sha256/$base" '.layers[:-1] == $old[0].layers' "$blob" >/dev/null
dst=.cache/oci/$id
if [[ ! -e $dst ]]; then mv -T "$layout" "$dst"; fi
[[ $(digest "$dst") == "$id" ]]
printf '%s\n' "$id"
