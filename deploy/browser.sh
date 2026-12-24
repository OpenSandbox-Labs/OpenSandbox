#!/usr/bin/env bash
# rootfs.sh 只把经过摘要校验的 Headless Shell 装进只读客体镜像。构建机不启动浏览器。
set -euo pipefail
root=$1
cache=$2
version=160.0.8195.19
archive="$cache/chrome-headless-shell-$version.zip"
sha=0809928b7d89fff5fbb0f135afd93b950be8d4260631eda83f9ab7bda23e5e2b
if [[ ! -s "$archive" ]]; then
  curl -fsSL --max-time 300 --retry 3 -o "$archive.part" \
    "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chrome-headless-shell-linux64.zip"
  mv "$archive.part" "$archive"
fi
printf '%s  %s\n' "$sha" "$archive" | sha256sum -c --status - || { echo "Chrome Headless Shell 校验失败" >&2; exit 1; }
mkdir -p "$root/opt" "$root/etc/fonts" "$root/usr/share/fonts" "$root/lib/x86_64-linux-gnu"
unzip -qo "$archive" -d "$root/opt"
mv "$root/opt/chrome-headless-shell-linux64" "$root/opt/browser"
chmod 0755 "$root/opt/browser/chrome-headless-shell"
# 与验收锁文件使用相同的 Playwright Core。仅解包已校验的库，不运行 npm 生命周期或另行安装浏览器。
pw_version=1.66.0
pw_archive="$cache/playwright-core-$pw_version.tgz"
pw_hash='VjAtmvoI0E5oNYeas7l4sVNybr2Q0fW67YLQGdXQgYvG4YV2DivtSDRaKnVuJuRYhqE6lBs/Mbq7B0FELupSjA=='
if [[ ! -s "$pw_archive" ]]; then
  curl -fsSL --max-time 180 --retry 3 -o "$pw_archive.part" \
    "https://registry.npmjs.org/playwright-core/-/playwright-core-$pw_version.tgz"
  mv "$pw_archive.part" "$pw_archive"
fi
[[ "$(openssl dgst -sha512 -binary "$pw_archive" | openssl base64 -A)" = "$pw_hash" ]] || { echo "Playwright 校验失败" >&2; exit 1; }
mkdir "$root/opt/browser/playwright-core"
tar --no-same-owner -xzf "$pw_archive" --strip-components=1 -C "$root/opt/browser/playwright-core"
# NSS 在运行时按名称加载这些库，ldd 不包含它们。仅复制指定的系统字体，禁止带入宿主配置和浏览器资料。
cp -L /lib/x86_64-linux-gnu/lib{softokn3,freeblpriv3,nssckbi}.so "$root/lib/x86_64-linux-gnu/"
cp /usr/share/fonts/truetype/dejavu/DejaVuSans{,-Bold,Mono}.ttf /usr/share/fonts/truetype/wqy/wqy-zenhei.ttc "$root/usr/share/fonts/"
cat > "$root/etc/fonts/fonts.conf" <<'XML'
<fontconfig>
  <dir>/usr/share/fonts</dir>
  <cachedir>/tmp/fontconfig</cachedir>
</fontconfig>
XML
