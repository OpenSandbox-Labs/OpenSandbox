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
for file in deploy/{install-release,init-pg,worker-install,distribution,volumes,compose/{init,worker,ssh,artifacts,juicefs,juicefs-client}}.sh; do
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
# 这里只检查发布机的 OCI 构建输入。安装后的签名挂载与真实执行由 release-smoke 验收。
umoci unpack --image ".cache/oci/$base:runtime" bundle
root=$PWD/bundle/rootfs
cmp deploy/opensandbox_memory.py "$root/usr/lib/python3.12/opensandbox_memory.py"
mkdir tests
cp "$probe" tests/template-toolchains.sh
bash tests/template-toolchains.sh "$root"
for bin in target/debug/opensandbox "$root/bin/opensandbox-guest" "$root/bin/opensandbox-interpreter"; do
  [[ -x $bin ]]
  libs=$(ldd "$bin")
  if [[ $bin == */opensandbox-guest ]]; then
    # 静态 PIE 无 PT_INTERP 项，不能意外重新链接解释器。
    if readelf -l "$bin" | grep ' INTERP '; then exit 1; fi
  fi
  [[ $libs != *'not found'* ]]
done
mkdir .state
for key in pg-user redis-token session.key worker.key artifact-access artifact-secret; do echo fixture > ".state/$key"; done
# 独立构造接入所需的公钥，不能借用构建机的密钥或状态目录。
export OPENSANDBOX_STATE=$temp/.state OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:19000
export OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$temp/test.pub
unset OPENSANDBOX_DISTRIBUTION_MODE OPENSANDBOX_JUICEFS_ROOT OPENSANDBOX_XFS_ROOT
openssl genpkey -algorithm ed25519 | openssl pkey -pubout > test.pub
bash deploy/worker-pack.sh --check
mkdir worker
bash deploy/worker-pack.sh | tar -C worker -xzf -
for file in target/debug/opensandbox .cache/{runsc,runsc-control,image} deploy/{worker-install,distribution,volumes,compose/juicefs-client}.sh; do
  cmp "$file" "worker/$file"
done
cmp test.pub worker/.state/distribution.pub
grep -Fxq OPENSANDBOX_DISTRIBUTION_MODE=lazy worker/.state/artifacts.env
grep -Fxq OPENSANDBOX_XFS_ROOT=/opt/opensandbox-worker/.state/xfs worker/.state/artifacts.env
[[ ! -e worker/.state/juicefs-pg && ! -e worker/.state/xfs.img ]]
[[ ! -e worker/.cache/images && ! -e worker/.cache/oci && ! -e worker/scoped && ! -e worker/.state/distribution.key ]]
