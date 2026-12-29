#!/usr/bin/env bash
# 可选桌面镜像。在 rootfs.sh 之后单独执行，只解包经 APT 索引校验的发行版包。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
source /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 24.04 && $(uname -m) == x86_64 ]] || {
  echo "桌面镜像需要 Ubuntu 24.04 x86_64" >&2; exit 1;
}
cache="$PWD/.cache"
mkdir -p "$cache/desktop/debs"
exec 9>"$cache/setup.lock"
flock 9
base=$(cat "$cache/image")
[[ $base =~ ^[a-f0-9]{64}$ && -d "$cache/images/$base" && -f "$cache/oci/$base/index.json" ]] || exit 1
stage=$(mktemp -d "$cache/desktop/build.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
packages=(
  xvfb evilwm nedit xdotool scrot x11-xkb-utils xkb-data x11-common libx11-data
  xfonts-utils xfonts-encodings xfonts-base xfonts-75dpi
  libxm4 libxdo3 libxkbcommon0 libxtst6 libimlib2t64 libxcomposite1 libxfixes3
  libx11-xcb1 libxcb-shm0 libgl1 libglx0 libglvnd0 libice6 libsm6 libx11-6
  libxau6 libxdmcp6 libxext6 libxfont2 libxft2 libxinerama1 libxmu6 libxrandr2
  libxrender1 libxt6t64 libaudit1 libbrotli1 libbsd0 libcap-ng0 libcap2
  libfontconfig1 fontconfig-config libfontenc1 libfreetype6 libgcrypt20 libgpg-error0 libjpeg-turbo8
  liblz4-1 libmd0 libpcre2-8-0 libpixman-1-0 libpng16-16t64 libselinux1
  libsystemd0 libunwind8 libuuid1 libxcb1 libxkbfile1 libzstd1
)
# 从空目录获取本次候选版本和强摘要，即使复用缓存也逐一校验，不执行安装脚本。
(cd "$stage"; apt-get -q --print-uris download "${packages[@]}") > "$stage/packages"
[[ $(wc -l < "$stage/packages") == ${#packages[@]} ]]
stamp=$(cat "$stage/packages" "$0" | sha256sum | cut -d' ' -f1)
old=$(cat "$cache/desktop/$base" 2>/dev/null || true)
if [[ $old =~ ^[a-f0-9]{64}$ && -x "$cache/images/$old/usr/bin/opensandbox-desktop" && -s "$cache/oci/$old/index.json" && -f "$cache/oci/$old/.build-$stamp" ]]; then
  echo "Linux desktop · ${old:0:12}"
  exit
fi
(cd "$cache/desktop/debs"; apt-get -qq -o Acquire::Retries=2 download "${packages[@]}")
pkg="$stage/pkg"
mkdir -p "$pkg"
while read -r _ file _ hash; do
  [[ $file != */* && $file == *.deb && $hash == SHA512:* ]]
  deb="$cache/desktop/debs/$file"
  printf '%s  %s\n' "${hash#SHA512:}" "$deb" | sha512sum --status -c -
  dpkg-deb -x "$deb" "$pkg"
done < "$stage/packages"

root="$stage/root"
lib=usr/lib/x86_64-linux-gnu
# X11 位图字体交给 Xvfb 直接读取。将它们放在 Fontconfig 的扫描目录外，
# 避免每个新桌面从只读 NAS 依次打开数百个 PCF 文件，阻塞窗口创建。
fonts=/usr/share/X11/fonts
mkdir -p "$root"/{usr/bin,usr/share/X11,"$lib"/imlib2/loaders}
cp "$pkg"/usr/bin/{Xvfb,xkbcomp,evilwm,nedit,xdotool,scrot} "$root/usr/bin"
cat > "$root/usr/bin/opensandbox-desktop" <<'X11'
#!/bin/sh
# X 服务、套接字和 XKB 缓存只存在于当前沙箱。使用普通用户，在无网络的 X11 显示器上运行。
export DISPLAY=:9
mkdir -p /tmp/.X11-unix
Xvfb "$DISPLAY" -screen 0 960x600x24 -nolisten tcp -noreset -extension GLX -extension MIT-SHM \
  -fp /usr/share/X11/fonts/misc,/usr/share/X11/fonts/75dpi &
server=$!
until xdotool getdisplaygeometry >/dev/null 2>&1; do
  kill -0 "$server" || exit 1
  sleep 0.1
done
exec evilwm -term /bin/false
X11
chmod 0755 "$root/usr/bin/opensandbox-desktop"
cp -a "$pkg/$lib"/lib*.so* "$root/$lib"
cp "$pkg/$lib/imlib2/loaders/png.so" "$root/$lib/imlib2/loaders/"
cp -a "$pkg"/usr/share/X11/{xkb,locale,XErrorDB} "$root/usr/share/X11"
cp -L "$pkg"/etc/X11/rgb.txt "$root/usr/share/X11/"
cp -a "$pkg/usr/share/fonts/X11" "$root$fonts"
mkdir -p "$root/etc/fonts"
cp "$pkg/etc/fonts/fonts.conf" "$root/etc/fonts/"
for family in misc 75dpi; do
  dir="$root$fonts/$family"
  LD_LIBRARY_PATH="$pkg/$lib" "$pkg/usr/bin/mkfontscale" -b -s -l "$dir"
  cat "$pkg"/etc/X11/fonts/"$family"/*.alias > "$dir/fonts.alias"
done
# 桌面模板独立保存完整的 OCI 布局，追加桌面文件时不改动基础镜像。
chmod -R u=rwX,go=rX "$root"
layout="$stage/layout"
mkdir "$layout"
cp "$cache/oci/$base"/{oci-layout,index.json} "$layout/"
cp -R --reflink=never "$cache/oci/$base/blobs" "$layout/"
# 固定到 2000 年，兼顾可重复构建与 ZIP 的时间范围。
tar --sort=name --mtime=@946684800 --owner=0 --group=0 --numeric-owner -C "$root" -cf - . |
  umoci raw add-layer --history.created 1970-01-01T00:00:00Z --image "$layout:runtime" /dev/stdin
umoci gc --layout "$layout"
image=$(jq -er '.manifests[0].digest | capture("^sha256:(?<id>[a-f0-9]{64})$").id' "$layout/index.json")
if [[ ! -d "$cache/images/$image" ]]; then
  umoci unpack --image "$layout:runtime" "$stage/bundle"
  mv "$stage/bundle/rootfs" "$cache/images/$image"
fi
if [[ ! -d "$cache/oci/$image" ]]; then mv "$layout" "$cache/oci/$image"; fi
touch "$cache/oci/$image/.build-$stamp"
echo "$image" > "$stage/image"
mv "$stage/image" "$cache/desktop/$base"
echo "Linux desktop · ${image:0:12}"
