#!/usr/bin/env bash
# 使用已经过校验的客体根目录与固定 runsc。白名单打包，不复制工作区、节点凭据和租户数据。
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 077
out=$PWD/.cache/ack
mkdir -p "$out"
stage=$(mktemp -d "$out/staging.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mode=${1:-all}
bin=${OPENSANDBOX_BIN:-target/debug/opensandbox}
im=$(cat .cache/image)
[[ $(uname -m) = x86_64 && $im =~ ^[0-9a-f]{64}$ ]] || exit 2
archive() {
  local name=$1
  shift
  # 固定时间和顺序，内容相同即可复用已分发层。保留镜像内部 UID、符号链接与访问权限。
  # 取 2000 年以兼容客户程序按源文件时间创建 ZIP。纪元零在 ZIP 时间范围之外。
  tar --format=gnu --mtime=@946684800 --numeric-owner --sort=name -cf - "$@" | gzip -1n > "$out/$name.tgz.tmp"
  mv "$out/$name.tgz.tmp" "$out/$name.tgz"
  (cd "$out"; sha256sum "$name.tgz" > "$name.sha256"; cat "$name.sha256")
}
if [[ $mode = control ]]; then
  # 只有集群内管控需要 kubectl 和 Web 静态文件。租户执行镜像不挂这层。
  tool=${OPENSANDBOX_KUBECTL:-$PWD/.cache/kube/kubectl}
  echo "ce77dd448bc306a1dee7b5913fa805b2dd1d6039340b8032b17be1b1c0c79f4d  $tool" | sha256sum --status -c -
  install -Dm755 "$tool" "$stage/opensandbox/kubectl"
  install -Dm644 /etc/ssl/certs/ca-certificates.crt "$stage/opensandbox/ca-certificates.crt"
  install -m644 -Dt "$stage/opensandbox/web" web/{console.js,console.css,manual.html,manual.js,index.html,tokens.css,opensandbox.svg}
  archive control -C "$stage" opensandbox
  exit 0
fi
if [[ $mode = all || $mode = base ]]; then
  mkdir -p "$stage/opensandbox/.cache/images"
  cp -a .cache/{image,runsc} "$stage/opensandbox/.cache/"
  cp -al ".cache/images/$im" "$stage/opensandbox/.cache/images/"
  # 桌面是独立根目录。仅携带同一基镜像派生的桌面，共用的文件由 tar 硬链接去重。
  printf '%s\n' "$im" > "$out/images.tmp"
  if [[ -s .cache/desktop/$im ]]; then
    desktop=$(cat ".cache/desktop/$im")
    [[ $desktop =~ ^[0-9a-f]{64}$ && -x .cache/images/$desktop/usr/bin/opensandbox-desktop ]] || exit 2
    mkdir -p "$stage/opensandbox/.cache/desktop"
    cp -a ".cache/desktop/$im" "$stage/opensandbox/.cache/desktop/"
    cp -al ".cache/images/$desktop" "$stage/opensandbox/.cache/images/"
    printf '%s\n' "$desktop" >> "$out/images.tmp"
  fi
  # 容器内控制命令只用这几个可信二进制，不安装通用运行环境。
  for tool in mount umount timeout tar; do
    install -Dm755 "/usr/bin/$tool" "$stage/usr/bin/$tool"
  done
  while read -r dep; do
    install -Dm755 "$dep" "$stage$dep"
  done < <(ldd "$bin" /usr/bin/{mount,umount,timeout,tar} | awk '/=> \// {print $3} /^[[:space:]]+\// && $1 !~ /:$/ {print $1}' | sort -u)
  archive base -C "$stage" lib lib64 usr opensandbox
  mv "$out/images.tmp" "$out/images"
fi
if [[ $mode = all || $mode = runner ]]; then
  install -Dm755 "$bin" "$stage/opensandbox/opensandbox"
  strip --strip-unneeded "$stage/opensandbox/opensandbox"
  archive runner -C "$stage" opensandbox/opensandbox
fi
