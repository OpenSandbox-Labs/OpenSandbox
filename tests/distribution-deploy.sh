#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
for file in opensandbox install.sh deploy/{distribution,volumes,compose/worker,compose/juicefs-client,systemd,worker-pack,worker-install,worker-ssh,install-release,local-doctor}.sh; do bash -n "$file"; done
# 不需要特权或联网即可核对代理、限流、缓存与独立部署边界。
bash deploy/distribution.sh render | ruby -ryaml -e '
  client = YAML.load(STDIN.read)
  abort unless client.dig("proxy","server") == {"ip"=>"127.0.0.1","port"=>65001}
  abort unless client.dig("proxy","prefetch") == false
  abort unless client.dig("scheduler","announceInterval") == "10s"
  abort unless client.dig("proxy","rules",0,"schedulingPolicy") == "always"
  abort unless client.dig("proxy","rules",0,"regex").include?("/public/")
  abort unless client.dig("upload","server","ip") == client.dig("host","ip")
  abort unless client.dig("download","backToSourceBandwidthLimit") == "32MB"
  gc = client.dig("gc","policy")
  abort unless client.dig("gc","interval") == "15s" && gc["taskTTL"] == "90s"
  abort unless gc["diskThreshold"] == "20GB" && gc["diskLowThresholdPercent"] < gc["diskHighThresholdPercent"]
  stack = YAML.respond_to?(:unsafe_load_file) ? YAML.unsafe_load_file("compose.p2p.yaml") : YAML.load_file("compose.p2p.yaml")
  services = stack.fetch("services")
  abort unless services.keys.sort == %w[manager postgres redis scheduler seed-a seed-b]
  %w[seed-a seed-b].each do |seed|
    abort unless services.dig(seed,"depends_on","scheduler","condition") == "service_healthy"
  end
  abort unless services.dig("scheduler","depends_on","manager","condition") == "service_healthy"
  %w[manager scheduler seed-a seed-b].each do |name|
    check = services.fetch(name).fetch("healthcheck")
    abort unless check.fetch("start_period") == "30s" && check.fetch("test").include?("/bin/grpc_health_probe")
  end
  services.each_value do |service|
    abort if service.fetch("image").include?("latest")
    abort unless service.fetch("ports",[]).all? { |port| port.start_with?("${MANAGER_IP:?}:") }
  end
'
if command -v docker >/dev/null && docker compose version >/dev/null; then
  MANAGER_IP=10.42.0.1 docker compose -f compose.p2p.yaml config -q
else
  echo 'SKIP docker compose config (Compose unavailable)'
fi
# 隔离的打包样例，避免读取开发机凭据或依赖预先构建的沙箱镜像。
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp"/{deploy/compose,.state,target/debug,.cache/desktop}
cp deploy/{worker-install,worker-pack,distribution,volumes}.sh "$tmp/deploy/"
cp deploy/compose/juicefs-client.sh "$tmp/deploy/compose/"
cd "$tmp"
if ! command -v flock >/dev/null; then
  echo 'MOCK flock (single-process fixture)'
  printf '#!/bin/sh\nexit 0\n' >flock
  chmod +x flock
  export PATH=$PWD:$PATH
fi
unset OPENSANDBOX_DISTRIBUTION_MODE OPENSANDBOX_DISTRIBUTION_DIR OPENSANDBOX_DRAGONFLY_PROXY OPENSANDBOX_REMOTE_WORKER
unset OPENSANDBOX_ARTIFACT_BUCKET OPENSANDBOX_LINK_MBPS OPENSANDBOX_DISTRIBUTION_ZONE
unset OPENSANDBOX_JUICEFS_ROOT OPENSANDBOX_XFS_ROOT OPENSANDBOX_XFS_SIZE_GIB
export OPENSANDBOX_STATE=$PWD/.state OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:19000
export OPENSANDBOX_DISTRIBUTION_SIGNING_KEY=$PWD/private.pem OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$PWD/public.pem
base=$(printf '%064d' 1) desktop=$(printf '%064d' 2)
echo "$base" >.cache/image
echo "$desktop" >".cache/desktop/$base"
touch .cache/runsc target/debug/opensandbox
chmod +x .cache/runsc target/debug/opensandbox
for key in pg-user redis-token session.key worker.key artifact-access artifact-secret admin.key; do echo fixture >".state/$key"; done
if bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
[[ ! -e private.pem && ! -e public.pem ]]

# 模拟只有 verity 的主机。单机和远端默认都要求按需加载，只有显式 local 才允许缺少 dm-clone。
echo 'MOCK kernel devices, filesystems and dmsetup targets'
mkdir tools
printf '%s\n' erofs overlay >filesystems
sed -e 's@/dev/mapper/control@/dev/null@g;s@/dev/loop-control@/dev/null@g;s@/proc/filesystems@filesystems@g' deploy/distribution.sh >deploy/probe.sh
for tool in mkcomposefs mkfs.erofs losetup veritysetup mount umount nbd-client nbdkit; do ln -s /usr/bin/false "tools/$tool"; done
printf '%s\n' '#!/bin/sh' 'echo verity' >tools/dmsetup
chmod +x tools/dmsetup
export PATH="$PWD/tools:$PATH"
if bash deploy/probe.sh check 2>/dev/null; then echo '未配置模式时绕过了 dm-clone 检查' >&2; exit 1; fi
if OPENSANDBOX_REMOTE_WORKER=1 bash deploy/probe.sh check 2>/dev/null; then exit 1; fi
if OPENSANDBOX_DISTRIBUTION_MODE=lazy bash deploy/probe.sh check 2>/dev/null; then exit 1; fi
if OPENSANDBOX_DISTRIBUTION_MODE=invalid bash deploy/probe.sh check 2>/dev/null; then exit 1; fi
# 以下只验收独立的密钥初始化流程，不依赖测试机的真实设备。
export OPENSANDBOX_DISTRIBUTION_MODE=local
bash deploy/probe.sh check
if ! openssl genpkey -algorithm ed25519 >private.pem 2>/dev/null; then
  echo 'SKIP Ed25519 trust setup (unsupported OpenSSL), MOCK PEM with EC'
  openssl ecparam -name prime256v1 -genkey -noout >private.pem
  openssl pkey -in private.pem -pubout >public.pem
else
  rm private.pem
  if OPENSANDBOX_REMOTE_WORKER=1 bash deploy/probe.sh init 2>/dev/null; then exit 1; fi
  [[ ! -e private.pem && ! -e public.pem ]]
  bash deploy/probe.sh init
  cp public.pem original.pem
  bash deploy/probe.sh init
  cmp original.pem public.pem
  openssl pkey -in private.pem -pubout | cmp - public.pem
  mv private.pem backup.pem
  if bash deploy/probe.sh init 2>/dev/null; then exit 1; fi
  OPENSANDBOX_REMOTE_WORKER=1 bash deploy/probe.sh init
  mkdir -p .state/distribution/scoped
  if OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$PWD/missing.pem bash deploy/probe.sh init 2>/dev/null; then exit 1; fi
  [[ ! -e private.pem ]]
  mv backup.pem private.pem
  openssl genpkey -algorithm ed25519 | openssl pkey -pubout >other.pem
  if OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$PWD/other.pem bash deploy/probe.sh init >/dev/null 2>&1; then exit 1; fi
fi

unset OPENSANDBOX_DISTRIBUTION_MODE
# 空盘在线接入仅携带基础与桌面摘要和验签公钥。源机不需要完整解包目录。
bash deploy/worker-pack.sh >default.tgz
tar xOf default.tgz .state/artifacts.env >actual
grep -Fxq OPENSANDBOX_DISTRIBUTION_MODE=lazy actual
grep -Fxq OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution actual
grep -Fxq OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=/opt/opensandbox-worker/.state/distribution.pub actual
grep -Fxq OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:39000 actual
tar tzf default.tgz >inventory
grep -Fxq deploy/distribution.sh inventory
grep -Fxq deploy/volumes.sh inventory
grep -Fxq deploy/compose/juicefs-client.sh inventory
grep -Fxq OPENSANDBOX_XFS_ROOT=/opt/opensandbox-worker/.state/xfs actual
grep -Fxq OPENSANDBOX_XFS_SIZE_GIB=64 actual
if grep -q OPENSANDBOX_JUICEFS_ROOT actual; then exit 1; fi
grep -Fxq ".cache/desktop/$base" inventory
if grep -Eq '^scoped/|^\.cache/(oci|images)|private.pem|admin.key|distribution.key' inventory; then exit 1; fi
# 纳管共享卷只复制元数据库密码。禁止将对象存储管理凭据、源机路径或数据盘放入归档。
export OPENSANDBOX_JUICEFS_ROOT=$PWD/source-mount OPENSANDBOX_XFS_ROOT=$PWD/source-xfs
if bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
for key in juicefs-pg juicefs-access juicefs-secret pg-root xfs.img; do echo fixture >".state/$key"; done
OPENSANDBOX_XFS_SIZE_GIB=32 bash deploy/worker-pack.sh >volumes.tgz
tar tzf volumes.tgz >inventory
tar xOf volumes.tgz .state/artifacts.env >actual
grep -Fxq .state/juicefs-pg inventory
grep -Fxq OPENSANDBOX_JUICEFS_ROOT=/opt/opensandbox-worker/.state/juicefs actual
grep -Fxq OPENSANDBOX_XFS_SIZE_GIB=32 actual
if grep -Eq 'source-mount|source-xfs|juicefs-(access|secret)|pg-root|xfs.img|fixture' actual inventory; then exit 1; fi
if OPENSANDBOX_XFS_SIZE_GIB=$'1\nX=1' bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
unset OPENSANDBOX_JUICEFS_ROOT OPENSANDBOX_XFS_ROOT
OPENSANDBOX_DISTRIBUTION_MODE=local bash deploy/worker-pack.sh >local.tgz
tar xOf local.tgz .state/artifacts.env | grep -Fxq OPENSANDBOX_DISTRIBUTION_MODE=local
if OPENSANDBOX_DISTRIBUTION_MODE=$'local\nX=1' bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
cat public.pem private.pem >mixed.pem
export OPENSANDBOX_DISTRIBUTION_DIR=/test OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=$PWD/mixed.pem
export OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001
export OPENSANDBOX_LINK_MBPS=2500 OPENSANDBOX_DISTRIBUTION_ZONE=zone-a
bash deploy/worker-pack.sh >worker.tgz
tar xOf worker.tgz .state/distribution.pub | cmp - public.pem
tar xOf worker.tgz .state/artifacts.env >actual
grep -qx OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 actual
if grep -q SIGNING_KEY actual; then exit 1; fi
if OPENSANDBOX_DRAGONFLY_PROXY=http://example.org bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
grep -qx OPENSANDBOX_LINK_MBPS=2500 actual
grep -qx OPENSANDBOX_DISTRIBUTION_ZONE=zone-a actual
grep -Fxq 'EnvironmentFile=/opt/opensandbox-worker/.state/artifacts.env' deploy/worker-install.sh
for bad in 0 -1 1.5 1000001 invalid; do
  if OPENSANDBOX_LINK_MBPS=$bad bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
done
if OPENSANDBOX_DISTRIBUTION_ZONE=$'zone-a\nEXTRA=value' bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
unset OPENSANDBOX_LINK_MBPS OPENSANDBOX_DISTRIBUTION_ZONE
bash deploy/worker-pack.sh >defaults.tgz
tar xOf defaults.tgz .state/artifacts.env >actual
if grep -Eq 'OPENSANDBOX_(LINK_MBPS|DISTRIBUTION_ZONE)=' actual; then exit 1; fi

# 无源站时只归档公开的已验证对象。签名算法和内核挂载另由 Linux 集成测试验收。
echo 'MOCK distribution verify-packs responses (offline packaging)'
unset OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_DRAGONFLY_PROXY OPENSANDBOX_DISTRIBUTION_DIR
if OPENSANDBOX_DISTRIBUTION_MODE=lazy bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
cat >target/debug/opensandbox <<'MOCK'
#!/usr/bin/env bash
set -eu
[[ $1 == distribution && $2 == verify-packs && $3 == public ]]
jq -e '.manifest' "$OPENSANDBOX_STATE/distribution/scoped/public/manifests/$4.json"
MOCK
root=.state/distribution/scoped/public
mkdir -p "$root"/{manifests,metadata,packs,verity,devices} .state/distribution/scoped/private
pack=$(printf '%064d' 3) tree=$(printf '%064d' 4)
for image in "$base" "$desktop"; do
  printf '{"manifest":{"metadata":"%s","packs":[{"id":"%s","verity":"%s"}]}}\n' "$image" "$pack" "$tree" >"$root/manifests/$image.json"
  echo fixture >"$root/metadata/$image.cfs"
done
echo fixture >"$root/verity/$tree.verity"
touch "$root/devices/secret" "$root/packs/unrelated.erofs" .state/distribution/scoped/private/secret
if bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
echo fixture >"$root/packs/$pack.erofs"
bash deploy/worker-pack.sh --check
bash deploy/worker-pack.sh >offline.tgz
tar xOf offline.tgz .state/artifacts.env >actual
grep -Fxq OPENSANDBOX_DISTRIBUTION_MODE=local actual
tar tzf offline.tgz >inventory
for image in "$base" "$desktop"; do
  grep -Fxq "scoped/public/manifests/$image.json" inventory
  grep -Fxq "scoped/public/metadata/$image.cfs" inventory
done
[[ $(grep -Fxc "scoped/public/packs/$pack.erofs" inventory) == 1 ]]
grep -Fxq "scoped/public/verity/$tree.verity" inventory
if grep -Eq 'secret|artifact-access|unrelated|^\.cache/(oci|images)|private.pem|admin.key|distribution.key' inventory; then exit 1; fi
echo 'PASS 单机和远端默认按需加载、显式整包、信任根、远端验签配置和离线包范围'
