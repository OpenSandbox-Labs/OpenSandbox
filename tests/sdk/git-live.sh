#!/usr/bin/env bash
# 由 sdk-live.sh 注入隔离工作区的地址和密钥，Rust 随 live 测试目标执行。
set -euo pipefail
cd "$(dirname "$0")/../.."
"${OPENSANDBOX_TEST_PYTHON:-/usr/bin/python3}" tests/sdk/git_live.py
echo 'PASS Python Git'
node --experimental-strip-types tests/sdk/git-live.mts
echo 'PASS TypeScript Git'
(cd sdk/go && go run ../../tests/sdk/git-live.go)
echo 'PASS Go Git'
if [[ -z ${OPENSANDBOX_GIT_CLONE_URL:-} ]]; then
  echo 'SKIP public HTTPS clone (set OPENSANDBOX_GIT_CLONE_URL)'
fi
