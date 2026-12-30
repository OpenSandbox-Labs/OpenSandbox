#!/usr/bin/env bash
# 只挂载本次测试创建的稀疏镜像。CI 不需要启动 Worker、下载镜像或使用部署盘。
set -euo pipefail
umask 077
bin=$(realpath "${1:?需要 opensandbox 测试二进制}")
cd "$(dirname "$0")/.."
unset OPENSANDBOX_JUICEFS_ROOT
state=$(mktemp -d /tmp/opensandbox-xfs.XXXXXXXX)
export OPENSANDBOX_STATE=$state OPENSANDBOX_XFS_ROOT=$state/xfs OPENSANDBOX_XFS_SIZE_GIB=1
cleanup() {
  bash deploy/volumes.sh unmount
  rm -rf --one-file-system -- "$state"
}
trap cleanup EXIT
bash deploy/volumes.sh xfs
"$bin" --ignored --exact disk::xfs::tests::real_project_quota | tee "$state/result"
grep -q 'test result: ok. 1 passed;' "$state/result"
echo 'PASS XFS 项目配额限制写入、在线调整和隔离回收'
"$bin" --ignored --exact checkpoint::remote::fork::tests::xfs_shared_extents | tee "$state/result"
grep -q 'test result: ok. 1 passed;' "$state/result"
echo 'PASS XFS 批量 Fork 共享盘块、独立配额和写入隔离'
