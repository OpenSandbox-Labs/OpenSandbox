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
export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-/var/lib/opensandbox/distribution}
# 首装后的默认路径必须是宿主已验签的只读文件视图，不能由旧的解包目录掩盖安装缺失。
base=$(<"$release/.cache/image")
[[ $base =~ ^[0-9a-f]{64}$ && ! -e $release/.cache/images/$base ]]
view=$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public/roots/$base
findmnt -n --mountpoint "$view" -t overlay -O ro >/dev/null
test -x "$view/bin/opensandbox-guest"
# 核对发行版的真实卷挂载。后续接管测试另建私有 XFS，避免在在线 Worker 的数据盘写入样例。
state=${OPENSANDBOX_STATE:-/var/lib/opensandbox/compose-worker}
OPENSANDBOX_STATE=$state OPENSANDBOX_JUICEFS_ROOT=${OPENSANDBOX_JUICEFS_ROOT:-$state/juicefs} \
  bash "$release/deploy/volumes.sh" check
# 全新安装应具备按需读缺块的能力，已有完整包时无需创建 NBD 映射。
[[ ${OPENSANDBOX_DISTRIBUTION_MODE:-lazy} == lazy ]]
[[ $(systemctl show -p KillMode --value opensandbox-compose-worker.service) == process ]]
ss -Hlnt 'sport = :65111' | grep -Fq '127.0.0.1:65111'
unset E2B_DEBUG OPENSANDBOX_VOLUME
work=$(mktemp -d /tmp/o.XXXXXXXX)
cleanup() {
  if [[ -e $work/.state/xfs.uuid ]]; then
    OPENSANDBOX_STATE=$work/.state OPENSANDBOX_XFS_ROOT=$work/.state/xfs bash "$work/deploy/volumes.sh" unmount || return 1
  fi
  rm -rf --one-file-system -- "$work"
}
trap cleanup EXIT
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

# 本机复用发行版签名挂载，不向接管样例提供发布机的 OCI 布局或解包目录。
mkdir -p target/debug .cache .state tests examples/recovery
cp -p "$release/target/debug/opensandbox" target/debug/
cp -p "$release"/.cache/{runsc,runsc-control,image} .cache/
mkdir -p deploy/compose
cp "$release"/deploy/{worker-pack.sh,worker-install.sh,distribution.sh,volumes.sh} deploy/
cp "$release"/deploy/compose/juicefs-client.sh deploy/compose/
ln -s "$repo/tests/node_modules" tests/node_modules
cp "$repo"/tests/{accept.sh,manual-examples.mjs,worker-artifacts.sh,worker-clean.sh,worker-takeover.sh,worker-takeover.mjs,recovery-points.mjs,runtime.mjs} tests/
cp "$repo"/tests/{volume-workers.sh,volume-scheduling.mjs,retain-volume.mjs} tests/
cp "$repo/examples/recovery/index.mjs" examples/recovery/
# 同机接管和手册用例共用完整包。本机的按需端口已由上面的真实服务占用。
export OPENSANDBOX_STATE="$work/.state" OPENSANDBOX_EXECUTOR=local OPENSANDBOX_DISTRIBUTION_MODE=local
unset OPENSANDBOX_JUICEFS_ROOT
export OPENSANDBOX_XFS_ROOT="$work/.state/xfs"
bash deploy/volumes.sh xfs
# 模拟重启重挂，必须沿用同一镜像并保留文件。
echo mounted >"$OPENSANDBOX_XFS_ROOT/probe"
uuid=$(<.state/xfs.uuid)
bash deploy/volumes.sh unmount
[[ ! -e $OPENSANDBOX_XFS_ROOT/probe ]]
bash deploy/volumes.sh xfs
[[ $(<.state/xfs.uuid) == "$uuid" && $(<"$OPENSANDBOX_XFS_ROOT/probe") == mounted ]]
for key in pg-user redis-token session.key worker.key artifact-access artifact-secret admin.key demo.key other.key; do
  api cat "/state/$key" > ".state/$key"
  test -s ".state/$key"
done
# 一个客户端沿用发行版已挂载的 JuiceFS，另一个独立挂载。两个 Worker 只操作随机测试命名空间。
install -m600 "$state/juicefs-pg" .state/juicefs-pg
OPENSANDBOX_JUICEFS_ROOT="$state/juicefs" \
  OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=${OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:-/etc/opensandbox/distribution.pub} \
  bash tests/volume-workers.sh
bash tests/accept.sh retain-volume
bash tests/worker-artifacts.sh offline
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
