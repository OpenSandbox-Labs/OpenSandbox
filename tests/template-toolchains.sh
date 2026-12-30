#!/usr/bin/env bash
# 使用独立的 runsc 状态目录，不连接控制面。指定的基础镜像需要启用 OPENSANDBOX_TOOLCHAINS=1 和浏览器。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
tmp=$(mktemp -d)
name=toolchain-probe-$$
r() { .cache/runsc --root="$tmp/state" --platform=systrap --network=none --gofer-network-namespace=new --directfs=false --dcache=0 --overlay2=none --ignore-cgroups "$@"; }
cleanup() {
  r delete --force "$name" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{context,work,bundle}
chown 1000:1000 "$tmp/work"
# 离线发行包测试显式传入本次临时解包目录，已安装节点检查真实签名挂载。
root=${1:-$(OPENSANDBOX_DISTRIBUTION_MODE=local target/debug/opensandbox distribution mount public "$(<.cache/image)")}
cat >"$tmp/bundle/config.json" <<JSON
{
  "ociVersion":"1.0.2","root":{"path":"$root","readonly":true},"hostname":"toolchain-probe",
  "process":{"terminal":false,"user":{"uid":1000,"gid":1000},"args":["/bin/opensandbox-guest","kernel"],
    "env":["HOME=/home/user","PATH=/usr/bin:/bin"],"cwd":"/home/user","noNewPrivileges":true,"capabilities":{}},
  "mounts":[{"destination":"/proc","type":"proc","source":"proc"},
    {"destination":"/tmp","type":"tmpfs","source":"tmpfs","options":["nosuid","nodev","mode=1777","size=16m"]},
    {"destination":"/home/user","type":"bind","source":"$tmp/work","options":["rbind","rw","nodev","nosuid"]}],
  "linux":{"namespaces":[{"type":"pid"},{"type":"mount"},{"type":"ipc"},{"type":"uts"},{"type":"network"}]}
}
JSON
r run --bundle="$tmp/bundle" --detach "$name" </dev/null >"$tmp/guest.log" 2>&1 || { cat "$tmp/guest.log";exit 1; }
r state "$name" | jq -e '.status=="running"'
r exec --user=1000:1000 "$name" /bin/bash -ec '
  cd /home/user
  export HOME=$PWD
  python3 -c "assert 6 * 7 == 42"
  node -e "if (6 * 7 !== 42) process.exit(1)"
  echo "class Answer { public static void main(String[] args) { System.out.println(6*7); } }" > Answer.java
  javac Answer.java
  java Answer | grep -qx 42
  echo "package main; import \"fmt\"; func main() { fmt.Println(6*7) }" > answer.go
  go run answer.go | grep -qx 42
  /opt/browser/chrome-headless-shell --version | grep -i chrome
'
echo '通过 Python、Node.js、Java、Go 执行及 Chromium 版本检查'
