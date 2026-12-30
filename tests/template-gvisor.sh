#!/usr/bin/env bash
# 使用独立的 runsc 状态目录，不连接控制面。指定的基础镜像需要 bash、sh、grep。
set -euo pipefail
cd "$(dirname "$0")/.."
: "${OPENSANDBOX_BUILD_BASE:?请指定固定摘要的测试基础镜像}" "${OPENSANDBOX_BUILDKIT_ADDR:?请指定 rootless BuildKit}"
[[ $OPENSANDBOX_BUILD_BASE =~ ^[a-zA-Z0-9/._:-]+@sha256:[0-9a-f]{64}$ ]]
umask 077
tmp=$(mktemp -d)
name=online-probe-$$
r() { .cache/runsc --root="$tmp/state" --platform=systrap --network=none --gofer-network-namespace=new --directfs=false --dcache=0 --overlay2=none --ignore-cgroups "$@"; }
cleanup() {
  r delete --force "$name" >/dev/null 2>&1 || true
  rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -p "$tmp"/{context,work,bundle}
chown 1000:1000 "$tmp/work"
echo ok >"$tmp/context/hello.txt"
chmod 755 "$tmp/context"
chmod 644 "$tmp/context/hello.txt"
printf 'FROM %s\nCOPY . /app/\nWORKDIR /app\nRUN --network=none test -f hello.txt\n' "$OPENSANDBOX_BUILD_BASE" >"$tmp/Dockerfile"
scope=$(printf '%s' "$name" | sha256sum | cut -d' ' -f1)
OPENSANDBOX_PRIVATE_SCOPE=$scope bash deploy/template-online.sh "$tmp" "$name" "$PWD/target/debug/opensandbox" >"$tmp/result"
id=$(tail -1 "$tmp/result" | jq -er 'select(.mount=="/") | .image | select(test("^[a-f0-9]{64}$"))')
test ! -e ".cache/imports/$name"
root=$(bash tests/template-view.sh "$scope" "$id")
cat >"$tmp/bundle/config.json" <<JSON
{
  "ociVersion":"1.0.2","root":{"path":"$root","readonly":true},"hostname":"online-probe",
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
r exec --user=1000:1000 "$name" /bin/bash -c 'grep -qx ok /app/hello.txt'
echo '{"op":"code","code":"import sys, ssl, sqlite3; print(sys.version)"}' |
  r exec --user=1000:1000 "$name" /bin/opensandbox-guest |
  jq -e '.failed==false and any(.events[];.type=="stdout" and (.text|startswith("3.12.16")))'
echo "通过 gVisor 只读根目录、应用文件检查与 Python 执行 $id"
bash tests/template-proof.sh "$id"
