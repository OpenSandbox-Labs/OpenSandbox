#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
cmp LICENSE sdk/python/LICENSE
python3 -m build --outdir "$out" sdk/python
python3 -m venv "$out/venv"
"$out/venv/bin/python" -m pip install --no-index "$out"/*.whl
npm ci --prefix sdk/typescript --ignore-scripts
(cd sdk/typescript && npm pack --pack-destination "$out")
npm install --prefix "$out" --ignore-scripts --no-audit --no-fund "$out"/*.tgz
# 从临时项目运行真实安装包，避免源码目录和本地依赖掩盖打包错误。
sed 's|"../../sdk/typescript/index.mts"|"@opensandbox-labs/sdk"|' tests/sdk/native.mts > "$out/native.mjs"
cp tests/sdk/native.py "$out/"
SDK_INSTALLED="$out" node tests/sdk/contracts.mjs
# 首次发布前公共索引中还没有 client，Cargo 在临时工作区内按依赖顺序验证两个包。
mkdir -p "$out/sdk/rust" "$out/client"
cp LICENSE "$out/"
for dir in client sdk/rust; do
  cp -R "$dir/src" "$dir/Cargo.toml" "$out/$dir/"
done
cp sdk/rust/Cargo.lock "$out/"
printf '[workspace]\nmembers = ["client","sdk/rust"]\nresolver = "3"\n' > "$out/Cargo.toml"
cargo package --manifest-path "$out/Cargo.toml" --workspace --allow-dirty
