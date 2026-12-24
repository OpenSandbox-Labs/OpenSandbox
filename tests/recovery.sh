#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
export RELAY_NAMESPACE="relay_test_$(openssl rand -hex 6)" RELAY_PORT=19687 RELAY_WORKER_PORT=19690 RELAY_TLS_PORT=0 RELAY_EXPORTER_PORT=19691
export RELAY_STATE="${RELAY_STATE:-$PWD/.state}"
exec 8>"$RELAY_STATE/drill.lock"
flock 8
bin=$PWD/target/debug/relay
cleanup(){
  local status=$?
  trap - EXIT
  "$bin" exporter-down || true
  "$bin" api-down || true
  "$bin" worker-down || true
  if ! "$bin" clean-test;then echo "保留故障现场 $RELAY_NAMESPACE" >&2;exit 1;fi
  exit "$status"
}
trap cleanup EXIT
echo "故障演练 $RELAY_NAMESPACE"
"$bin" worker-up 8>&-
"$bin" api-up 8>&-
"$bin" exporter-up 8>&-
"$bin" drill-test
