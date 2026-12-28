#!/usr/bin/env bash
# 只复制固定清单内的工具与共享库。镜像由内容寻址，旧快照继续使用原镜像。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
cache="$PWD/.cache"
mkdir -p "$cache/images" "$cache/oci"
exec 9>"$cache/setup.lock"
flock 9
version=20260810.0
arch=$(uname -m)
case "$arch" in
  x86_64)
    runsc_hash=4463ce276e207f5a516a08ec627a768a19cf7bed0094d522b0810bee3424585caa8d344e093204012b974f5c508ab2362dcb0d7236f0c1992fccc426beeb7ffc
    node_arch=x64
    node_hash='IUPhYvEZMuxK5isuiosZwtFGZb7Q/M12pG3JrWF12azSAxSnAoRira5Nlt6FuWvxQJglRQVltLoBwPNPOUYXKw==' ;;
  aarch64)
    runsc_hash=26a306b4c51a54dd5c44f4c602d5326b92c1ba02757c591847d53f2cad448c0f838b1d8f7bd93cc50eb8d6ec88073c5d4b4a14b53bc572338ced49f42d618f9f
    node_arch=arm64
    node_hash='/QRxQQbxM+ociUFSUNGqBNASBrIu9swJtf5pRfqSfeyIIyAV5GR1OG2cdIPPP/sLfcBik0T7KEJniQq5y4LdMA==' ;;
  *) echo "仅支持 x86_64 或 aarch64" >&2; exit 1 ;;
esac
if [[ ! -s "$cache/runsc" ]]; then
  curl -fsSL --max-time 300 --retry 3 -o "$cache/runsc.part" "https://storage.googleapis.com/gvisor/releases/release/$version/$arch/runsc"
  mv "$cache/runsc.part" "$cache/runsc"
fi
printf '%s  %s\n' "$runsc_hash" "$cache/runsc" | sha512sum --status -c -
chmod 0755 "$cache/runsc"
if [[ ! -s "$cache/node.tgz" ]]; then
  curl -fsSL --max-time 300 --retry 3 -o "$cache/node.part" "https://registry.npmjs.org/node-linux-$node_arch/-/node-linux-$node_arch-22.22.0.tgz"
  mv "$cache/node.part" "$cache/node.tgz"
fi
[[ "$(openssl dgst -sha512 -binary "$cache/node.tgz" | openssl base64 -A)" = "$node_hash" ]] || { echo "Node 校验失败" >&2; exit 1; }
if [[ "${1:-}" = verify-client ]];then exit 0;fi
guest="${OPENSANDBOX_GUEST:-$PWD/guest/target/debug/opensandbox-guest}"
interpreter="${guest%/*}/opensandbox-interpreter"
[[ -x "$guest" && -x "$interpreter" ]] || { echo "请先编译 opensandbox-guest" >&2; exit 1; }
browser=0
if [[ "$arch" = x86_64 && "${OPENSANDBOX_BROWSER:-1}" = 1 ]]; then browser=1; fi
# CA 更新也要触发重建，避免新沙箱继续使用过期的信任链。
ca_bundle=/etc/ssl/certs/ca-certificates.crt
toolchains=${OPENSANDBOX_TOOLCHAINS:-0}
packages=(openjdk-21-jdk-headless openjdk-21-jre-headless golang-1.22-go golang-1.22-src)
versions=
if [[ $toolchains == 1 ]]; then
  versions=$(apt-cache policy "${packages[@]}")
fi
stamp="$( { echo "$browser $toolchains $versions"; sha256sum "$guest" "$interpreter" "$0" deploy/browser.sh deploy/opensandbox_memory.py /usr/bin/{busybox,python3.12,curl,git} /usr/lib/git-core/git-remote-http /bin/bash "$ca_bundle"; } | sha256sum | cut -d' ' -f1)"
if [[ -s "$cache/image" && -s "$cache/oci/$(cat "$cache/image")/index.json" && -x "$cache/images/$(cat "$cache/image")/bin/opensandbox-guest" && -f "$cache/oci/$(cat "$cache/image")/.build-$stamp" ]]; then
  echo "gVisor $version · $(cut -c1-12 "$cache/image")"
  exit
fi
stage="$(mktemp -d "$cache/staging.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
root="$stage/root"
mkdir -p "$root"/{bin,tmp,dev,proc,etc,home/user,usr/bin,usr/lib,mnt,sys}
printf 'user:x:1000:1000::/home/user:/bin/bash\n' > "$root/etc/passwd"
printf 'user:x:1000:\n' > "$root/etc/group"
printf '127.0.0.1 localhost\n' > "$root/etc/hosts"
# 使用与宿主测试工具相同的固定 npm 归档；不把宿主配置或登录信息打进模板。
npm_hash='tFABtwt8S5KDs6DKs4p8uQ+u+8Hpx4ReD6bmkrPzPI0hsYkRWIkY/esz6ZtHyHvqVOltTB9DM/812Lx++SIXRw=='
if [[ ! -s "$cache/npm.tgz" ]]; then
  curl -fsSL --retry 3 --max-time 180 https://registry.npmjs.org/npm/-/npm-10.9.5.tgz -o "$stage/npm.tgz"
  mv "$stage/npm.tgz" "$cache/npm.tgz"
fi
[[ "$(openssl dgst -sha512 -binary "$cache/npm.tgz" | openssl base64 -A)" == "$npm_hash" ]] || exit 1
mkdir -p "$root/usr/lib/npm"
tar xzf "$cache/npm.tgz" --strip-components=1 --no-same-owner -C "$root/usr/lib/npm"
ln -s ../../bin/env "$root/usr/bin/env"
ln -s ../lib/npm/bin/npm-cli.js "$root/usr/bin/npm"
ln -s ../lib/npm/bin/npx-cli.js "$root/usr/bin/npx"
cp /usr/bin/busybox /bin/bash "$root/bin/"
cp "$guest" "$root/bin/opensandbox-guest"
cp "$interpreter" "$root/bin/opensandbox-interpreter"
# 随镜像一起寻址，旧 Guest 不支持连续帧时仍使用一次性 exec。
touch "$root/.opensandbox-channel-v1"
# 挂载选项跟随不可变镜像，升级 Worker 时旧检查点仍使用原始配置。
touch "$root/.opensandbox-asset-cache-v1"
for t in sh cat cp mv rm mkdir ls head tail wc cut sort uniq id stat env printf echo pwd sed grep awk find xargs tr du df ps sleep date uname touch base64 sha256sum tar gzip tee dirname basename ln chmod diff seq timeout whoami top which true false yes readlink dd od free vi wget nc httpd kill xxd realpath tty stty setsid; do
  ln -s busybox "$root/bin/$t"
done
tar -xzf "$cache/node.tgz" -C "$root/usr/bin" --strip-components=2 package/bin/node
cp /usr/bin/{python3.12,curl,git} "$root/usr/bin/"
install -Dm644 "$ca_bundle" "$root$ca_bundle"
# Git 通过独立 helper 访问 HTTPS，只带发行版工具和空模板目录，不继承宿主配置。
# 本地和裸仓库克隆会通过 PATH 启动 Git 的传输子命令。
for name in git-upload-pack git-receive-pack git-upload-archive; do ln -s git "$root/usr/bin/$name"; done
mkdir -p "$root/usr/share/git-core/templates"
install -Dm755 /usr/lib/git-core/git-remote-http "$root/usr/lib/git-core/git-remote-http"
ln -s git-remote-http "$root/usr/lib/git-core/git-remote-https"
ln -s python3.12 "$root/usr/bin/python3"
ln -s python3.12 "$root/usr/bin/python"
rsync -a --exclude=__pycache__ --exclude=sitecustomize.py --exclude=test --exclude=ensurepip --exclude=dist-packages --exclude=site-packages /usr/lib/python3.12 "$root/usr/lib/"
install -m 0644 deploy/opensandbox_memory.py "$root/usr/lib/python3.12/"
ldd /bin/bash /usr/bin/{python3.12,curl,git} /usr/lib/git-core/git-remote-http /usr/lib/python3.12/lib-dynload/*.so "$guest" "$interpreter" "$root/usr/bin/node" > "$stage/ldd"
if [[ $toolchains == 1 ]]; then
  # 仅解包 Ubuntu 签名仓库中的编译器，不执行安装脚本，也不复制宿主机的 Java 配置。
  mkdir "$stage/debs"
  (cd "$stage/debs" && apt-get download "${packages[@]}")
  for deb in "$stage"/debs/*.deb; do dpkg-deb -x "$deb" "$stage/sdk"; done
  jdk=java-21-openjdk-$(dpkg --print-architecture)
  mkdir -p "$root/usr/share" "$root/usr/lib/jvm"
  mv "$stage/sdk/usr/lib/jvm/$jdk" "$root/usr/lib/jvm/"
  mv "$stage/sdk/etc/java-21-openjdk" "$root/etc/"
  mv "$stage/sdk/usr/lib/go-1.22" "$root/usr/lib/"
  mv "$stage/sdk/usr/share/go-1.22" "$root/usr/share/"
  for bin in java javac jar; do ln -s "../lib/jvm/$jdk/bin/$bin" "$root/usr/bin/$bin"; done
  # /tmp 只有 16 MiB，编译中间文件计入工作盘配额。
  cat > "$root/usr/bin/go" <<'GO'
#!/bin/sh
export GOTMPDIR=${GOTMPDIR:-$HOME}
exec /usr/lib/go-1.22/bin/go "$@"
GO
  chmod +x "$root/usr/bin/go"
  ldd "$root/usr/lib/jvm/$jdk/lib/server/libjvm.so" >> "$stage/ldd"
fi
if (( browser )); then
  bash deploy/browser.sh "$root" "$cache"
  ldd "$root/opt/browser/chrome-headless-shell" /lib/x86_64-linux-gnu/libsoftokn3.so >> "$stage/ldd"
fi
if grep -q "not found" "$stage/ldd"; then echo "缺少运行库" >&2;exit 1;fi
awk '/ => \// {print $3} /^\s*\/.*\(0x/ {print $1} $1 ~ /^\// && $2 ~ /^\(0x/ {print $1}' "$stage/ldd" | sort -u |
while read -r path; do
  mkdir -p "$root$(dirname "$path")"
  cp -L "$path" "$root$path"
done
chmod -R u=rwX,go=rX "$root"
chmod 0755 "$root/bin/"{bash,busybox,opensandbox-guest,opensandbox-interpreter} "$root/usr/bin/"{python3.12,node,curl,git}
# 用标准 OCI 工具生成清单和压缩层，再从发布物解包，保证本地与远端使用同一文件系统。
layout="$stage/layout"
umoci init --layout "$layout"
umoci new --image "$layout:runtime"
# 固定到 2000 年，兼顾可重复构建与 ZIP 的时间范围。
tar --sort=name --mtime=@946684800 --owner=0 --group=0 --numeric-owner -C "$root" -cf - . |
  umoci raw add-layer --history.created 1970-01-01T00:00:00Z --image "$layout:runtime" /dev/stdin
umoci config --no-history --created 1970-01-01T00:00:00Z --image "$layout:runtime" --config.user 1000:1000 --config.workingdir /home/user --config.entrypoint /bin/opensandbox-guest
umoci gc --layout "$layout"
image=$(jq -er '.manifests[0].digest | capture("^sha256:(?<id>[a-f0-9]{64})$").id' "$layout/index.json")
if [[ ! -d "$cache/images/$image" ]]; then
  umoci unpack --image "$layout:runtime" "$stage/bundle"
  mv "$stage/bundle/rootfs" "$cache/images/$image"
fi
if [[ ! -d "$cache/oci/$image" ]]; then mv "$layout" "$cache/oci/$image"; fi
touch "$cache/oci/$image/.build-$stamp"
echo "$image" > "$stage/image"
mv "$stage/image" "$cache/image"
echo "gVisor $version · ${image:0:12}"
