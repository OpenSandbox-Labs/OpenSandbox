#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export OPENSANDBOX_NAMESPACE="opensandbox_test_$(openssl rand -hex 6)" OPENSANDBOX_PORT=19687 OPENSANDBOX_WORKER_PORT=19690 OPENSANDBOX_TLS_PORT=0 OPENSANDBOX_EXPORTER_PORT=19691
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}"
export OPENSANDBOX_XFS_ROOT=${OPENSANDBOX_XFS_ROOT:-$OPENSANDBOX_STATE/xfs}
bash deploy/volumes.sh xfs
exec 8>"$OPENSANDBOX_STATE/drill.lock"
flock 8
bin=$PWD/target/debug/opensandbox
cleanup(){
  local status=$?
  trap - EXIT
  "$bin" exporter-down || true
  "$bin" api-down || true
  "$bin" worker-down || true
  if ! "$bin" clean-test;then echo "保留故障现场 $OPENSANDBOX_NAMESPACE" >&2;exit 1;fi
  exit "$status"
}
trap cleanup EXIT
echo "故障演练 $OPENSANDBOX_NAMESPACE"
"$bin" worker-up 8>&-
"$bin" api-up 8>&-
"$bin" exporter-up 8>&-
"$bin" drill-test
