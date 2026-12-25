#!/usr/bin/env bash
# 由 accept.sh 创建独立工作区并持有验收锁，禁止对普通工作区运行。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ && ${OPENSANDBOX_PORT:-} =~ ^[1-5][0-9]{4}$ && ${OPENSANDBOX_URL:-} = "http://127.0.0.1:$OPENSANDBOX_PORT" ]] || {
  echo 'Run bash tests/accept.sh native-sdk' >&2
  exit 2
}
export PATH="$PATH:$HOME/.cargo/bin:/usr/local/go/bin"
command -v go >/dev/null || { echo 'Install Go 1.22+ and add its bin directory to PATH' >&2; exit 2; }
command -v cargo >/dev/null || { echo 'Install Rust 1.95+ and add Cargo to PATH' >&2; exit 2; }
# 默认 Node 20 不识别 .mts。优先使用当前支持类型擦除的运行时。
if ! node --experimental-strip-types -e '' 2>/dev/null && [[ -x /opt/node22/bin/node ]]; then
  export PATH="/opt/node22/bin:$PATH"
fi
node --experimental-strip-types -e '' || { echo 'Use Node 22.6+ for TypeScript' >&2; exit 2; }
python=${OPENSANDBOX_TEST_PYTHON:-/usr/bin/python3}
[[ $python = /* && -x $python ]] || { echo 'Set OPENSANDBOX_TEST_PYTHON to an absolute Python executable' >&2; exit 2; }
# 复用 runtime 的实例标识校验，避免把 demo 密钥发送给复用旧端口的其他服务。
node --input-type=module -e "import {client} from './tests/runtime.mjs'; await (await client()).logout()"
export PYTHONPATH="$PWD/sdk/python"
export E2B_API_KEY
E2B_API_KEY=$(cat "$OPENSANDBOX_STATE/demo.key")
"$python" tests/sdk/native.py
echo 'PASS Python lifecycle'
node --experimental-strip-types tests/sdk/native.mts
echo 'PASS TypeScript lifecycle'
(cd sdk/go && go run ../../tests/sdk/native.go)
echo 'PASS Go lifecycle'
bash tests/sdk/git-live.sh
cargo test --locked --manifest-path sdk/rust/Cargo.toml --test live -- --ignored
echo 'PASS Rust lifecycle'
"$python" examples/coding_agent.py
echo 'PASS coding agent'
# 测试空间销毁时回收构建出的模板。示例本身在普通工作区会保留模板供复用。
OPENSANDBOX_TEAM_ID=demo "$python" examples/build_template.py
echo 'PASS template build and launch'
if [[ -x ".cache/images/$(cat .cache/image)/opt/browser/chrome-headless-shell" ]]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  script="$PWD/examples/browser_agent.py"
  (cd "$tmp" && "$python" "$script")
  [[ $(od -An -tx1 -N8 "$tmp/browser-result.png" | tr -d ' ') = 89504e470d0a1a0a ]]
  echo 'PASS browser agent PNG'
else
  echo 'SKIP browser agent (Chromium template unavailable)'
fi
