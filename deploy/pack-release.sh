#!/usr/bin/env bash
# 在 Ubuntu 24.04 构建机运行，安装机无需 Rust 工具链。
set -euo pipefail
cd "$(dirname "$0")/.."
. /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 24.04 && $(uname -m) == x86_64 ]]
out=$(realpath -m "${1:-dist}")
mkdir -p "$out"
name=opensandbox-worker-linux-amd64.tar.gz
export PYO3_PYTHON=/usr/bin/python3.12 CARGO_PROFILE_RELEASE_LTO=false
cargo build --locked --release --bin opensandbox
bash deploy/build-guest.sh --release
bash deploy/build-control.sh
export OPENSANDBOX_GUEST="$PWD/guest/target/release/opensandbox-guest"
OPENSANDBOX_TOOLCHAINS=1 OPENSANDBOX_BROWSER=1 bash deploy/rootfs.sh
exec 9>.cache/setup.lock
flock -s 9
base=$(<.cache/image)
[[ $base =~ ^[a-f0-9]{64}$ ]]
# 兼容现有纳管脚本的固定路径，不覆盖开发机的 debug 构建。
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
install -Dm755 target/release/opensandbox "$stage/target/debug/opensandbox"
# 只发布版本库中的部署文件和当次镜像，排除宿主密钥、其他模板和缓存。
git ls-files -z -- deploy compose.yaml compose.p2p.yaml opensandbox install.sh LICENSE > "$stage/list"
tar --owner=0 --group=0 -cf - --null -T "$stage/list" \
  .cache/runsc .cache/runsc-control .cache/image ".cache/oci/$base" \
  -C "$stage" target/debug/opensandbox | gzip -1 > "$out/$name"
(cd "$out" && sha256sum "$name" > "$name.sha256")
