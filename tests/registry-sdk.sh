#!/usr/bin/env bash
# 每个客户端都上传同一份真实归档，独立等待其模板试跑完成。
set -euo pipefail
[[ ${OPENSANDBOX_NAMESPACE:-} =~ ^opensandbox_test_[a-f0-9]{12}$ ]]
node --input-type=module -e "import {client} from './tests/runtime.mjs'; await (await client()).logout()"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export OPENSANDBOX_TEST_ARCHIVE="$tmp/image.tar" E2B_API_KEY PYTHONPATH="$PWD/sdk/python"
E2B_API_KEY=$(cat "$OPENSANDBOX_STATE/demo.key")
mkdir -p "$tmp/tree"/{bin,home/user,etc,dev/pts,proc,tmp,mnt/live,usr/bin}
cp /usr/bin/busybox "$tmp/tree/bin"
ln -s busybox "$tmp/tree/bin/sh"
chmod -R a+rX "$tmp/tree"
tar -C "$tmp/tree" -cf "$tmp/layer.tar" .
umoci init --layout "$tmp/oci"
umoci new --image "$tmp/oci:runtime"
umoci raw add-layer --image "$tmp/oci:runtime" "$tmp/layer.tar"
skopeo copy --quiet "oci:$tmp/oci:runtime" "docker-archive:$OPENSANDBOX_TEST_ARCHIVE:localhost/sdk:latest"
"${OPENSANDBOX_TEST_PYTHON:-/usr/bin/python3.12}" tests/sdk/native.py
echo PASS-Python-import
node --experimental-strip-types tests/sdk/native.mts
echo PASS-TypeScript-import
(cd sdk/go && go run ../../tests/sdk/native.go)
echo PASS-Go-import
cargo test --locked --manifest-path sdk/rust/Cargo.toml --test live -- --ignored
echo PASS-Rust-import
cargo run --quiet --locked --manifest-path client/Cargo.toml --bin opensandboxctl -- import-image cli-import --archive "$OPENSANDBOX_TEST_ARCHIVE" --wait | jq -e '.data.status == "ready" and .data.templateID != null'
echo PASS-CLI-import
