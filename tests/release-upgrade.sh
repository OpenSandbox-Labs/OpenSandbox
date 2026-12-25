#!/usr/bin/env bash
# 专用 Ubuntu 空机验收，两个目录分别放置已生成的 Release 和校验文件。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $# == 6 && $EUID == 0 && ! -e /opt/opensandbox/current ]] || {
  echo '在未安装的测试机执行 sudo bash tests/release-upgrade.sh OLD_TAG OLD_DIR OLD_IMAGE NEW_TAG NEW_DIR NEW_IMAGE' >&2
  exit 2
}
state=/var/lib/opensandbox/compose-worker
release=/usr/local/sbin/opensandbox-release
OPENSANDBOX_RELEASE_DIR=$2 OPENSANDBOX_RELEASE_IMAGE=$3 bash deploy/install-release.sh install "$1"
marker=$(mktemp "$state/.release-check.XXXXXX")
trap 'rm -f "$marker"' EXIT
sha256sum "$state"/{pg-user,session.key,worker.key,artifact-secret} > "$marker"
verify() {
  [[ $(readlink /opt/opensandbox/current) == "/opt/opensandbox/releases/$1" ]]
  sha256sum --status -c "$marker"
  systemctl is-active --quiet opensandbox-compose-worker.service
  "$release" admin | grep -q '#login='
}
verify "$1"
"$release" check "$4" | grep -q '可升级'
OPENSANDBOX_RELEASE_DIR=$5 OPENSANDBOX_RELEASE_IMAGE=$6 "$release" upgrade "$4"
verify "$4"
"$release" rollback
verify "$1"
