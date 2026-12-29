#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
for file in deploy/{distribution,worker-pack,worker-install}.sh; do bash -n "$file"; done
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
mkdir -p "$tmp"/{deploy,.state,target/debug}
cp deploy/{worker-install,worker-pack,distribution}.sh "$tmp/deploy/"
cd "$tmp"
if ! command -v flock >/dev/null; then
  echo 'MOCK flock (single-process fixture)'
  printf '#!/bin/sh\nexit 0\n' >flock
  chmod +x flock
  export PATH=$PWD:$PATH
fi
base=$(printf '%064d' 1)
mkdir -p ".cache/images/$base/bin" ".cache/oci/$base"
echo "$base" >.cache/image
echo '{}' >".cache/oci/$base/index.json"
for exec_file in .cache/runsc target/debug/opensandbox ".cache/images/$base/bin/opensandbox-guest"; do
  touch "$exec_file"
  chmod +x "$exec_file"
done
for key in pg-user redis-token session.key worker.key; do echo fixture >".state/$key"; done
unset OPENSANDBOX_ARTIFACT_ENDPOINT OPENSANDBOX_DRAGONFLY_PROXY OPENSANDBOX_DISTRIBUTION_DIR
export OPENSANDBOX_STATE="$PWD/.state"
bash deploy/worker-pack.sh >default.tgz
[[ -z $(tar xOf default.tgz .state/artifacts.env) ]]
if ! openssl genpkey -algorithm ed25519 >private.pem 2>/dev/null; then
  echo 'MOCK PEM format with EC (Ed25519 unavailable)'
  openssl ecparam -name prime256v1 -genkey -noout >private.pem
fi
openssl pkey -in private.pem -pubout >public.pem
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
grep -Fxq 'EnvironmentFile=-/opt/opensandbox-worker/.state/artifacts.env' deploy/worker-install.sh
for bad in 0 -1 1.5 1000001 invalid; do
  if OPENSANDBOX_LINK_MBPS=$bad bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
done
if OPENSANDBOX_DISTRIBUTION_ZONE=$'zone-a\nEXTRA=value' bash deploy/worker-pack.sh --check 2>/dev/null; then exit 1; fi
unset OPENSANDBOX_LINK_MBPS OPENSANDBOX_DISTRIBUTION_ZONE
bash deploy/worker-pack.sh >defaults.tgz
tar xOf defaults.tgz .state/artifacts.env >actual
if grep -Eq 'OPENSANDBOX_(LINK_MBPS|DISTRIBUTION_ZONE)=' actual; then exit 1; fi
