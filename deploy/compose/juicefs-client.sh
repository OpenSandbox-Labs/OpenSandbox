#!/bin/sh
# 宿主、远端 Worker 和初始化镜像共用同一份上游发行包摘要。
set -eu
version=1.4.2
case $(uname -m) in
  x86_64) arch=amd64; sha=79648a0a67145bf42ca4e8336578c13a5bbc9a0bd34df340b3b93dac1e975247 ;;
  aarch64|arm64) arch=arm64; sha=19f72a30d3642a2f7971c8c4a31d2647de62f19520716e85c3a777de5f4c9036 ;;
  *) echo 'Unsupported JuiceFS architecture' >&2; exit 1 ;;
esac
bin=/usr/local/bin/juicefs
if [ -x "$bin" ] && "$bin" version | grep -Eq '^juicefs version 1\.4\.2([+ -]|$)'; then exit 0; fi
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
url="https://github.com/juicedata/juicefs/releases/download/v$version/juicefs-$version-linux-$arch.tar.gz"
curl -fsSL --retry 4 --proto '=https' --proto-redir '=https' "$url" -o "$tmp/client.tgz"
echo "$sha  $tmp/client.tgz" | sha256sum -c -
tar -C "$tmp" -xzf "$tmp/client.tgz" juicefs
install -m 755 "$tmp/juicefs" "$bin"
"$bin" version
