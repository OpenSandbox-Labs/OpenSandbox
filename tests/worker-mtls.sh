#!/usr/bin/env bash
# 不依赖系统证书，在专用命名空间验证双向鉴权和不停服轮换。
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
dir=$(mktemp -d "$PWD/.cache/mtls.XXXXXXXX")
trap 'rm -rf "$dir"' EXIT
issue(){
  local path="$dir/$1"
  mkdir "$path"
  (
    cd "$path"
    openssl req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 -subj /CN=test-ca -keyout ca.key -out ca.pem
    for role in server client; do
      openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=$role" -keyout "$role.key" -out "$role.csr"
      printf 'extendedKeyUsage=%sAuth\nsubjectAltName=IP:127.0.0.1\n' "$role" > extensions
      openssl x509 -req -in "$role.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 1 -extfile extensions -out "$role.pem"
    done
    cat client.key >> client.pem
  )
}
issue first
issue next
ln -s first "$dir/current"
export OPENSANDBOX_WORKER_MTLS="$dir/current"
bash tests/accept.sh mtls
