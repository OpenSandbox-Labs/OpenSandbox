#!/usr/bin/env bash
# 从实际试跑的摘要反查证据，避免把另一个成功构建的扫描结果当作本次验收依据。
set -euo pipefail
cd "$(dirname "$0")/.."
id=$1
[[ $id =~ ^[0-9a-f]{64}$ ]]
: "${OPENSANDBOX_VERIFY_KEY:?需要构建验签公钥}"
key=$(realpath "$OPENSANDBOX_VERIFY_KEY")
# 相同内容可能多次构建，只有本次公钥能验过的完整证据才可采信。
for dir in .cache/attestations/"$id"/scan-*; do
  [[ -f $dir/evidence.sig ]] || continue
  if ! cosign verify-blob --key "$key" --insecure-ignore-tlog --signature "$dir/evidence.sig" "$dir/evidence"; then continue; fi
  cd "$dir"
  { echo "sha256:$id"; sha256sum sbom.spdx.json scan.json; } | cmp - evidence
  jq -e --arg digest "sha256:$id" '(.spdxVersion | startswith("SPDX-")) and any(.packages[]; .versionInfo == $digest)' sbom.spdx.json
  jq -e --arg digest "sha256:$id" '.descriptor.name == "grype" and .source.target.manifestDigest == $digest and (.matches | type == "array" and all(.[]; (.vulnerability.severity | ascii_downcase) as $s | $s != "high" and $s != "critical"))' scan.json
  echo "通过 最终镜像摘要与 SPDX 清单、Grype 高危及严重漏洞门禁、证据哈希和独立验签 $id"
  exit 0
done
echo "未找到通过验签的构建证据 $id" >&2
exit 1
