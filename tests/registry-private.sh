#!/usr/bin/env bash
# 仅在专用测试节点运行。回环 HTTPS 仓库使用临时 CA、只在本次测试有效的凭据和独立容器。
set -euo pipefail
umask 077
host=127.0.0.1:46798
dir=/etc/containers/certs.d/$host
mkdir -p /etc/containers/certs.d
mkdir "$dir"
work=$(mktemp -d)
cleanup() {
  if [[ -n ${container:-} ]]; then docker rm -fv "$container" >/dev/null; fi
  rm -rf -- "$work" "$dir"
}
trap cleanup EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 -keyout "$work/key" -out "$dir/ca.crt" 2>/dev/null
cp "$dir/ca.crt" "$work/cert"
openssl rand -hex 24 >"$work/token"
# 仅用于生成本地仓库所需的 bcrypt 口令文件。
/usr/bin/python3.12 -c 'import crypt,sys;print("probe:"+crypt.crypt(sys.stdin.read().strip(),crypt.mksalt(crypt.METHOD_BLOWFISH)))' <"$work/token" >"$work/users"
container=$(docker run -d --rm -p "$host:5000" -v "$work:/fixture:ro" -e REGISTRY_HTTP_TLS_CERTIFICATE=/fixture/cert -e REGISTRY_HTTP_TLS_KEY=/fixture/key -e REGISTRY_AUTH=htpasswd -e REGISTRY_AUTH_HTPASSWD_REALM=test -e REGISTRY_AUTH_HTPASSWD_PATH=/fixture/users registry:2)
for i in {1..15};do
  if [[ $(curl -s --cacert "$dir/ca.crt" -o /dev/null -w '%{http_code}' "https://$host/v2/") == 401 ]];then break;fi
  sleep 1
done
skopeo login --authfile "$work/auth.json" -u probe --password-stdin "$host" <"$work/token"
export OPENSANDBOX_IMAGE_IMPORT=1 OPENSANDBOX_REGISTRIES="docker.io,ghcr.io,$host" REGISTRY_FIXTURE="$work"
bash tests/accept.sh registry
