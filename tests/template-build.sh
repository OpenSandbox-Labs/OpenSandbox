#!/usr/bin/env bash
# 在已安装的 Linux 主机运行。使用 scratch 避免拉取外部基础镜像。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
context="$tmp/local context"
mkdir "$context"
printf 'FROM scratch\nCOPY message /message\n' > "$context/Dockerfile"
printf 'template-build-%s\n' "$$" > "$context/message"
chmod 0644 "$context/message"
deny() {
  local rc=0
  ./opensandbox template-build "$@" || rc=$?
  [[ $rc == 2 ]]
}
deny "$context" os-test-dockerfile
deny --trust-context "$context" os-test-dockerfile windows/amd64
deny --trust-context "$tmp" os-test-dockerfile
platform=linux/amd64
if [[ $(uname -m) == aarch64 ]];then platform=linux/arm64;fi
# 在严格掩码下构建，非 root 的沙箱进程仍需穿过两个父目录读取文件。
umask 077
result=$(./opensandbox template-build --trust-context "$context" os-test-dockerfile "$platform")
id=$(node -e '
const x=JSON.parse(process.argv[1])
if(x.name!=="os-test-dockerfile" || x.platform!==process.argv[2] || !/^[a-f0-9]{64}$/.test(x.image) || x.digest!=="sha256:"+x.image) process.exit(1)
console.log(x.image)' "$result" "$platform")
root=$(bash tests/template-view.sh public "$id")
for dir in "$root/opt" "$root/opt/imported"; do
  [[ $(stat -c %a "$dir") == 755 ]]
done
cmp "$context/message" "$root/opt/imported/message"
echo "通过 Dockerfile 构建与签名模板文件校验 $id"
