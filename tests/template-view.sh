#!/usr/bin/env bash
# 新导入只留下签名文件包，验收必须读取真实的只读挂载。
set -euo pipefail
cd "$(dirname "$0")/.."
scope=$1 id=$2
[[ $id =~ ^[a-f0-9]{64}$ && ! -e .cache/oci/$id && ! -e .cache/images/$id ]] ||
  { echo "导入摘要无效或仍保留旧镜像副本 $id" >&2; exit 1; }
root=$(OPENSANDBOX_DISTRIBUTION_MODE=local target/debug/opensandbox distribution mount "$scope" "$id")
findmnt -n --mountpoint "$root" -t overlay -O ro >/dev/null
printf '%s\n' "$root"
