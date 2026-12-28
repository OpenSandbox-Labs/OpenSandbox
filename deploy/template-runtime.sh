#!/usr/bin/env bash
# 只操作受信基础镜像和空白暂存目录，不对上游文件树执行 ldd、chroot 或写操作。
set -euo pipefail
base=$1 stage=$2 bin=$3
fallback=${4:-0}
runtime=$stage/.opensandbox
mkdir -p "$runtime/lib" "$stage/$bin"
guest=$stage/$bin/opensandbox-guest
cp "$base/bin/opensandbox-guest" "$guest"
# 解释器链接 CPython 3.12。固定补丁版本和发布摘要，不把宿主浏览器、桌面或系统服务库带入客体。
arch=$(uname -m)
case $arch in
  x86_64) hash=482ab7e324d42b0701f9ae88a8a86e9591b84a9a89d69e91d760796474609aad ;;
  aarch64) hash=377068f63325422b75679c9c1b3f9a73d5630ea545b289cfe4bc6b969dfd1c20 ;;
  *) exit 2 ;;
esac
archive="cpython-3.12.16+20261215-$arch-unknown-linux-gnu-install_only_stripped.tar.gz"
pkg=".cache/$archive"
if [[ ! -e $pkg ]]; then
  tmp=$(mktemp .cache/guest-python.XXXXXXXX)
  trap 'rm -f "$tmp"' EXIT
  curl -fsSL --retry 2 --max-time 180 "https://github.com/astral-sh/python-build-standalone/releases/download/20261215/${archive/+/%2B}" -o "$tmp"
  echo "$hash  $tmp" | sha256sum --check --status
  mv "$tmp" "$pkg"
fi
echo "$hash  $pkg" | sha256sum --check --status
tar xzf "$pkg" --strip-components=1 -C "$runtime" --exclude='*/site-packages' --exclude='*/ensurepip' \
  --exclude='*/test' --exclude='*/__pycache__' --exclude='*/tkinter' --exclude='*/_tkinter*' \
  python/lib/libpython3.12.so.1.0 python/lib/python3.12 python/lib/libncursesw.so.6
# 只为动态程序重写加载器。旧基础镜像的 Guest 自带解释器，新版仅解释器需要加载器。
bins=("$guest")
if [[ -x "$base/bin/opensandbox-interpreter" ]]; then
  cp "$base/bin/opensandbox-interpreter" "$stage/$bin/"
  bins=("$stage/$bin/opensandbox-interpreter")
  if patchelf --print-interpreter "$guest" >/dev/null 2>&1; then bins+=("$guest"); fi
fi
loader=$(patchelf --print-interpreter "${bins[0]}")
cp -L "$loader" "$runtime/lib/"
# 保留镜像自带的 Bash。精简镜像缺失时补齐管理命令和持久解释器所需的 Bash。
if [[ $fallback == 1 ]]; then
  cp "$base/bin/bash" "$stage/$bin/bash"
  bins+=("$stage/$bin/bash")
fi
# 仅向用户 Python 暴露辅助模块，不让 guest 的独立标准库覆盖镜像自己的解释器。
install -Dm644 "$(dirname "$0")/opensandbox_memory.py" "$runtime/helpers/opensandbox_memory.py"
install -m644 "$runtime/helpers/opensandbox_memory.py" "$runtime/lib/python3.12/"
LD_LIBRARY_PATH="$runtime/lib" ldd "${bins[@]}" "$runtime"/lib/python3.12/lib-dynload/*.so >"$stage/ldd"
if grep -q 'not found' "$stage/ldd"; then echo 'guest 动态库缺失' >&2; exit 1; fi
awk '/ => \// {print $3}' "$stage/ldd" | sort -u | while read -r dep; do
  [[ $dep == "$runtime/"* ]] || cp -L "$dep" "$runtime/lib/"
done
for executable in "${bins[@]}"; do
  patchelf --set-interpreter "/.opensandbox/lib/${loader##*/}" --force-rpath --set-rpath /.opensandbox/lib "$executable"
done
chmod -R u=rwX,go=rX "$stage"
