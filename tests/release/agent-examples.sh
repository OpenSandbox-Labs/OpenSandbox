#!/usr/bin/env bash
# 仅在全新、可销毁的 Ubuntu 发布验收机执行。复用已安装制品，不编译或覆盖运行中的程序。
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
repo=$PWD
release=/opt/opensandbox/current
[[ $EUID == 0 && -x $release/target/debug/opensandbox ]]
set -a
source /etc/opensandbox/opensandbox.env
set +a
[[ ${COMPOSE_PROJECT_NAME:-} =~ ^osci[a-z0-9_-]*$ ]] || {
  echo '需要使用 COMPOSE_PROJECT_NAME=osci 安装的独立验收栈' >&2
  exit 2
}
api() { (cd "$release" && docker compose exec -T api "$@" </dev/null); }
for field in PORT PG_PORT REDIS_PORT ARTIFACT_ENDPOINT ARTIFACT_BUCKET; do
  value=$(api printenv "OPENSANDBOX_$field")
  export "OPENSANDBOX_$field=$value"
done
export OPENSANDBOX_URL="http://127.0.0.1:$OPENSANDBOX_PORT"
unset E2B_DEBUG OPENSANDBOX_VOLUME
work=$(mktemp -d /tmp/o.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
cd "$work"

# 下载文件只写入私有临时目录。密钥从当前实例读取，不写入命令行或日志。
E2B_API_KEY=$(api cat /state/demo.key)
[[ -n $E2B_API_KEY ]]
export E2B_API_KEY
node "$repo/tests/quickstart.mjs"
node "$repo/tests/release/guide-sdk.mjs"
# 通过已安装的 Worker 验证 Git 二进制补丁、分支与离线 npm 项目。
PYTHONPATH="$repo/sdk/python" "$OPENSANDBOX_GUIDE_PYTHON" "$repo/tests/sdk/git_live.py"
node --experimental-strip-types "$repo/tests/sdk/git-live.mts"
node "$repo/tests/manual-python.mjs" --live
node "$repo/tests/release/defaults.mjs"
for example in coding data browser long-running multi-agent credentials serverless persistence mcp; do
  echo "Running examples/$example"
  node "$repo/examples/$example/index.mjs"
done
unset E2B_API_KEY

# 复用发行包解压的镜像。接管脚本会重新打包二进制和 runsc，二者必须是普通文件。
mkdir -p target/debug .cache .state tests examples/recovery
cp -p "$release/target/debug/opensandbox" target/debug/
cp -p "$release"/.cache/{runsc,runsc-control,image} .cache/
ln -s "$release"/.cache/{images,oci} .cache/
mkdir deploy
cp "$release"/deploy/{worker-pack.sh,worker-install.sh} deploy/
ln -s "$repo/tests/node_modules" tests/node_modules
cp "$repo"/tests/{accept.sh,manual-examples.mjs,worker-takeover.sh,worker-takeover.mjs,recovery-points.mjs,runtime.mjs} tests/
cp "$repo/examples/recovery/index.mjs" examples/recovery/
export OPENSANDBOX_STATE="$work/.state" OPENSANDBOX_EXECUTOR=local
for key in pg-user redis-token session.key worker.key artifact-access artifact-secret admin.key demo.key other.key; do
  api cat "/state/$key" > ".state/$key"
  test -s ".state/$key"
done
echo 'Running examples/recovery'
node examples/recovery/index.mjs
export PATH="$repo/client/target/debug:$PATH"
if command -v opensandboxctl >/dev/null; then
  mkdir portal; ln -s "$repo/portal/manual-source" portal/manual-source
  bash tests/accept.sh manual
else
  echo "opensandboxctl required" >&2; exit 1
fi
echo 'PASS quickstart, default templates and 10 Agent examples'
