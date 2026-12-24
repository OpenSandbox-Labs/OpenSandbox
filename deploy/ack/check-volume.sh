#!/usr/bin/env bash
set -euo pipefail
# 单机例外仅适用于固定的本地卷，不能放宽现有多节点集群的共享读写要求。
if [[ ${OPENSANDBOX_SINGLE_NODE:-0} == 1 ]]; then
  jq -e '.status.phase=="Bound" and .spec.volumeName=="opensandbox-local-images" and (.status.accessModes|index("ReadWriteOnce")!=null)' >/dev/null
  echo '通过  制品卷 Bound · 单节点 RWO'
else
  jq -e '.status.phase=="Bound" and (.status.accessModes|index("ReadWriteMany")!=null)' >/dev/null
  echo '通过  制品卷 Bound · RWX'
fi
