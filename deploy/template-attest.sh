#!/usr/bin/env bash
set -euo pipefail
umask 077
layout=$1 id=$2 out=$3
: "${OPENSANDBOX_SIGN_KEY:?需指定 cosign 签名密钥路径}" "${OPENSANDBOX_VERIFY_KEY:?需指定验签公钥路径}"
mkdir -p "$out"
cd "$out"
# 扫描最终注入 guest 的镜像，签名同时绑定运行清单和 SBOM。任一步失败都不能发布别名。
syft "oci-dir:$layout" -o spdx-json=sbom.spdx.json
grype sbom:sbom.spdx.json --fail-on high -o json > scan.json
printf 'sha256:%s\n' "$id" > evidence
sha256sum sbom.spdx.json scan.json >> evidence
cosign sign-blob --yes --key "$OPENSANDBOX_SIGN_KEY" --tlog-upload=false --output-signature evidence.sig evidence >&2
cosign verify-blob --key "$OPENSANDBOX_VERIFY_KEY" --insecure-ignore-tlog --signature evidence.sig evidence >&2
