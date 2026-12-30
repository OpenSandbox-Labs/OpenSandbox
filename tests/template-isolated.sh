#!/usr/bin/env bash
# 在独立测试工程运行。要求 BuildKit 已就绪、Grype 本地库已更新、编译器支持静态链接。
set -euo pipefail
cd "$(dirname "$0")/.."
: "${OPENSANDBOX_BUILDKIT_ADDR:?请指定专用 rootless BuildKit}"
: "${GRYPE_DB_CACHE_DIR:?请指定已更新的 Grype 数据库绝对目录}"
umask 077
tmp=$(mktemp -d)
name="isolated-test-$$"
trap 'rm -rf "$tmp"; rm -f ".cache/imports/$name"' EXIT
export HOME=$tmp COSIGN_PASSWORD='' OPENSANDBOX_SIGN_KEY=$tmp/cosign.key OPENSANDBOX_VERIFY_KEY=$tmp/cosign.pub
unset OPENSANDBOX_BUILD_CACHE OPENSANDBOX_PRIVATE_BUILD
export GRYPE_DB_AUTO_UPDATE=false
(cd "$tmp" && cosign generate-key-pair)
mkdir "$tmp/context"
# 只带一个可信程序。既验证隔离边界，也避免把宿主工具集带入测试镜像。
cc -static -Os -s -x c -o "$tmp/context/probe" - <<'C'
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(void) {
    if (access("/var/run/docker.sock", F_OK) == 0 || getenv("OPENSANDBOX_SIGN_KEY") || getenv("COSIGN_PASSWORD")) return 1;
    FILE *output = fopen("/result", "w");
    if (!output || fputs("ok\n", output) < 0) return 2;
    return fclose(output);
}
C
chmod 0755 "$tmp/context/probe"
cat >"$tmp/context/Dockerfile" <<'DOCKER'
FROM scratch
COPY probe /bin/probe
RUN ["/bin/probe"]
DOCKER
case $(uname -m) in
  x86_64) platform=linux/amd64 ;;
  aarch64) platform=linux/arm64 ;;
  *) exit 2 ;;
esac
build() { bash deploy/template-build.sh --isolated "$tmp/context" "$name" "$platform"; }
# 不允许悄悄切换到本机有权限的默认构建器。
if OPENSANDBOX_BUILDKIT_ADDR=unix://"$tmp/missing" build; then exit 1; fi
test ! -e ".cache/imports/$name"
if ! build >"$tmp/response"; then
  test ! -e ".cache/imports/$name"
  echo "构建或门禁失败，未发布别名" >&2
  exit 1
fi
id=$(cat ".cache/imports/$name")
jq -e --arg id "$id" '.image==$id and .mount=="/"' "$tmp/response"
view=$(bash tests/template-view.sh public "$id")
test "$(cat "$view/result")" = ok
evidence=$(ls -td ".cache/attestations/$id/"*/ | head -1)
(
  cd "$evidence"
  test "$(head -1 evidence)" = "sha256:$id"
  tail -n +2 evidence | sha256sum -c -
  jq -e '.spdxVersion | startswith("SPDX-")' sbom.spdx.json
  jq -e '.matches | type == "array"' scan.json
  verify() { cosign verify-blob --key "$OPENSANDBOX_VERIFY_KEY" --insecure-ignore-tlog --signature evidence.sig "$1"; }
  verify evidence
  cp evidence "$tmp/changed"
  echo tampered >>"$tmp/changed"
  if verify "$tmp/changed"; then exit 1; fi
)
# 在私有命名空间验证刚发布的根文件系统。保留其根权限，只补运行时挂载点。
export root="$tmp/root"
cp -a "$view" "$root"
mkdir -p "$root"/{dev,proc,home/user}
chmod 755 "$root/home"
chown 1000:1000 "$root/home/user"
touch "$root/dev/null"
export request='{"op":"code","code":"import sys, ssl, sqlite3, hashlib; print(sys.version)"}'
unshare --mount --pid --fork --net --kill-child bash -ec '
mount --bind /dev/null "$root/dev/null"
mount -t proc -o nosuid,noexec,nodev proc "$root/proc"
chroot --userspec=1000:1000 "$root" /bin/opensandbox-guest kernel &
pid=$!
trap "kill $pid 2>/dev/null || true" EXIT
for i in {1..100}; do
  kill -0 "$pid"
  if echo "{\"op\":\"ping\"}" | chroot --userspec=1000:1000 "$root" /bin/opensandbox-guest | grep -q "\"ok\":true"; then break; fi
  sleep 0.05
done
echo "$request" | chroot --userspec=1000:1000 "$root" /bin/opensandbox-guest
' | jq -e '.failed == false and any(.events[]; .type=="stdout" and (.text | startswith("3.12.16 ")))'
echo "通过 rootless 构建、扫描、验签、篡改拒绝和 Python 执行 $id"
