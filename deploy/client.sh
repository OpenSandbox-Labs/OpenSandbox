#!/usr/bin/env bash
# 官方 JS SDK、MCP 客户端和浏览器测试依赖留在项目目录，不覆盖系统的 node。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export npm_config_cache="$PWD/.cache/npm"
tools="$PWD/.cache/tools"
mkdir -p "$tools/bin"
exec 8>"$tools/install.lock"
flock 8
if [[ ! -x "$tools/bin/node" || "$("$tools/bin/node" -v)" != v22.22.0 ]];then
  # 基础镜像已校验 Node 归档；在宿主单独解压，宿主不执行来自任意客户模板的文件。
  bash deploy/rootfs.sh verify-client
  tar xzf .cache/node.tgz --strip-components=1 -C "$tools" package/bin/node
fi
export PATH="$tools/bin:$PATH"
if [[ ! -x "$tools/bin/npm" || "$(npm -v)" != 10.9.5 ]];then
  digest='tFABtwt8S5KDs6DKs4p8uQ+u+8Hpx4ReD6bmkrPzPI0hsYkRWIkY/esz6ZtHyHvqVOltTB9DM/812Lx++SIXRw=='
  curl -fsSL --retry 3 --max-time 180 https://registry.npmjs.org/npm/-/npm-10.9.5.tgz -o "$tools/npm.tgz"
  [[ "$(openssl dgst -sha512 -binary "$tools/npm.tgz" | openssl base64 -A)" == "$digest" ]] || exit 1
  mkdir -p "$tools/npm"
  tar xzf "$tools/npm.tgz" --strip-components=1 --no-same-owner -C "$tools/npm"
  ln -sfn ../npm/bin/npm-cli.js "$tools/bin/npm"
  rm "$tools/npm.tgz"
fi
stamp="$(sha256sum tests/package-lock.json tests/package.json|sha256sum|cut -d' ' -f1)"
if [[ ! -d tests/node_modules/e2b || ! -f "tests/node_modules/.$stamp" ]]; then
  npm ci --prefix tests --ignore-scripts --prefer-offline --no-audit --no-fund
  touch "tests/node_modules/.$stamp"
fi
if [[ "${1:-}" == browser && -z "${OPENSANDBOX_CHROME:-}" ]] && ! command -v google-chrome >/dev/null && ! command -v chromium >/dev/null; then
  # 仅执行真实浏览器验收时才安装 Chromium 及系统库。
  export PLAYWRIGHT_BROWSERS_PATH="$PWD/.cache/browsers"
  node tests/node_modules/playwright-core/cli.js install chromium --with-deps --only-shell
fi
