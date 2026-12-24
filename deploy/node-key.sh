#!/usr/bin/env bash
# 在 Worker 本机生成身份。私钥只写入受保护的配置目录，标准输出仅供管理员登记公钥。
set -euo pipefail
umask 077
dir=${OPENSANDBOX_CONFIG_DIR:-${OPENSANDBOX_STATE:-.state}}
key="$dir/node.pem"
if [[ ! -e "$key" ]]; then
  tmp=$(mktemp "$dir/.node.XXXXXXXX")
  trap 'rm -f "$tmp"' EXIT
  openssl genpkey -algorithm Ed25519 -out "$tmp"
  ln "$tmp" "$key"
fi
openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
printf '\n'
