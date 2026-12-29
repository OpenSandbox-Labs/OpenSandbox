#!/usr/bin/env bash
# 独立解包验证，避免源码树或已有凭据掩盖漏打包。
set -euo pipefail
probe=$(realpath "$(dirname "$0")/../template-toolchains.sh")
cd "${1:-dist}"
name=opensandbox-worker-linux-amd64.tar.gz
sha256sum -c "$name.sha256"
temp=$(mktemp -d)
trap 'rm -rf -- "$temp"' EXIT
tar -xzf "$name" -C "$temp"
cd "$temp"
[[ ! -e .state && ! -e Cargo.toml ]]
for file in deploy/{install-release,init-pg,worker-install,distribution,compose/{init,worker,ssh,artifacts}}.sh; do
  bash -n "$file"
done
docker compose config -q
test -s compose.p2p.yaml
bash deploy/distribution.sh render >/dev/null
.cache/runsc --version
test -x .cache/runsc-control
.cache/runsc-control "$temp" </dev/null
base=$(<.cache/image)
[[ ! -d .cache/images ]]
mkdir .cache/images
umoci unpack --image ".cache/oci/$base:runtime" bundle
mv bundle/rootfs ".cache/images/$base"
cmp deploy/opensandbox_memory.py ".cache/images/$base/usr/lib/python3.12/opensandbox_memory.py"
mkdir tests
cp "$probe" tests/template-toolchains.sh
bash tests/template-toolchains.sh
for bin in target/debug/opensandbox ".cache/images/$base/bin/opensandbox-guest" ".cache/images/$base/bin/opensandbox-interpreter"; do
  [[ -x $bin ]]
  libs=$(ldd "$bin")
  if [[ $bin == */opensandbox-guest ]]; then
    # 静态 PIE 无 PT_INTERP 项，不能意外重新链接解释器。
    if readelf -l "$bin" | grep ' INTERP '; then exit 1; fi
  fi
  [[ $libs != *'not found'* ]]
done
mkdir .state
for key in pg-user redis-token session.key worker.key; do echo fixture > ".state/$key"; done
bash deploy/worker-pack.sh --check
OPENSANDBOX_PACK_CACHED="$base-" bash deploy/worker-pack.sh | tar -tzf - > inventory
grep -Fx target/debug/opensandbox inventory
grep -Fx .cache/runsc-control inventory
grep -Fx deploy/worker-install.sh inventory
