#!/usr/bin/env bash
# 分开验证签名链，避免把 guest 漏洞导致的拒绝误报为签名工具故障。
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
: "${OPENSANDBOX_BUILDKIT_ADDR:?请指定 rootless BuildKit}" "${GRYPE_DB_CACHE_DIR:?请指定已更新的 Grype 数据库绝对目录}"
socket=${OPENSANDBOX_BUILDKIT_ADDR#unix://}
[[ $socket == /* && -S $socket && ! -L $socket && $(stat -c %u "$socket") != 0 ]]
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export HOME=$tmp COSIGN_PASSWORD='' OPENSANDBOX_SIGN_KEY=$tmp/cosign.key OPENSANDBOX_VERIFY_KEY=$tmp/cosign.pub
export GRYPE_DB_AUTO_UPDATE=false
(cd "$tmp" && cosign generate-key-pair)
mkdir "$tmp/context"
printf 'FROM scratch\nCOPY sample /sample\n' >"$tmp/context/Dockerfile"
echo sample >"$tmp/context/sample"
buildctl --addr "$OPENSANDBOX_BUILDKIT_ADDR" build --frontend dockerfile.v0 \
  --local context="$tmp/context" --local dockerfile="$tmp/context" --output "type=oci,tar=false,dest=$tmp/layout"
id=$(jq -er '.manifests[0].digest | split(":")[1]' "$tmp/layout/index.json")
bash deploy/template-attest.sh "$tmp/layout" "$id" "$tmp/report"
cd "$tmp/report"
test "$(head -1 evidence)" = "sha256:$id"
tail -n +2 evidence | sha256sum -c -
jq -e '.spdxVersion | startswith("SPDX-")' sbom.spdx.json
jq -e '.matches | length == 0' scan.json
cp evidence changed
echo bad >>changed
if cosign verify-blob --key "$OPENSANDBOX_VERIFY_KEY" --insecure-ignore-tlog --signature evidence.sig changed >changed.log 2>&1; then exit 1; fi
grep -qi 'invalid signature' changed.log
echo "通过独立镜像签名、清单核对与篡改拒绝 $id"
