#!/usr/bin/env bash
# 只复制固定清单内的工具与共享库。镜像由内容寻址，旧快照继续使用原镜像。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
cache="$PWD/.cache"
mkdir -p "$cache/images"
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
[[ -x "$guest" ]] || { echo "请先编译 opensandbox-guest" >&2; exit 1; }
browser=0
if [[ "$arch" = x86_64 && "${OPENSANDBOX_BROWSER:-1}" = 1 ]]; then browser=1; fi
# CA 更新也要触发重建，避免新沙箱继续使用过期的信任链。
ca_bundle=/etc/ssl/certs/ca-certificates.crt
stamp="$( { echo "$browser"; sha256sum "$guest" "$0" deploy/browser.sh /usr/bin/{busybox,python3.12,curl,git} /usr/lib/git-core/git-remote-http /bin/bash "$ca_bundle"; } | sha256sum | cut -d' ' -f1)"
if [[ -s "$cache/image" && -f "$cache/images/$(cat "$cache/image")/.build-$stamp" ]]; then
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
cp /usr/bin/busybox /bin/bash "$root/bin/"
cp "$guest" "$root/bin/opensandbox-guest"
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
ldd /bin/bash /usr/bin/{python3.12,curl,git} /usr/lib/git-core/git-remote-http /usr/lib/python3.12/lib-dynload/*.so "$guest" "$root/usr/bin/node" > "$stage/ldd"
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
chmod 0755 "$root/bin/"{bash,busybox,opensandbox-guest} "$root/usr/bin/"{python3.12,node,curl,git}
image=$(cd "$root" && { echo "$version"; find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum; find . -type l -printf '%p %l\n' | LC_ALL=C sort; } | sha256sum | cut -d' ' -f1)
if [[ ! -e "$cache/images/$image" ]]; then
  # 镜像写入完成后只读发布。只对字节和元数据均相同的普通文件复用上版 inode，保留旧快照引用。
  previous=$(cat "$cache/image" 2>/dev/null || true)
  if [[ "$previous" =~ ^[0-9a-f]{64}$ && -d "$cache/images/$previous" ]]; then
    rsync -ac --link-dest="$cache/images/$previous" "$root/" "$stage/dedup/"
    root="$stage/dedup"
  fi
  mv "$root" "$cache/images/$image"
fi
touch "$cache/images/$image/.build-$stamp"
echo "$image" > "$stage/image"
mv "$stage/image" "$cache/image"
echo "gVisor $version · ${image:0:12}"
