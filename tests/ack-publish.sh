#!/usr/bin/env bash
# 只用隔离空卷和随机生成的数据，绝不执行正式发布脚本的建 Pod 或切换清单逻辑。
set -euo pipefail
cd "$(dirname "$0")/.."
[[ ${1:-} == --run && ${OPENSANDBOX_K8S_NAMESPACE:-}  =~ ^[a-z0-9][a-z0-9-]{0,45}$ ]] || {
  echo '需选择沙箱命名空间并显式传入 --run' >&2
  exit 2
}
source deploy/ack/publish.sh
export OPENSANDBOX_PUBLISH_SOURCE=stdin
image=${OPENSANDBOX_K8S_BOOTSTRAP_IMAGE:-registry-ap-northeast-1-vpc.ack.aliyuncs.com/acs/busybox@sha256:f7ca5a32c10d51aeda3b4d01c61c6061f497893d7f6628b92f822f7117182a57}
name=opensandbox-check-publish-$(openssl rand -hex 8)
work=$(mktemp -d "$PWD/.check-publish.XXXXXXXX")
cache=$work
export PUBLISH_TEST_CLI="$kubectl" PUBLISH_TEST_DIR="$work"
cleanup() {
  local status=$? remaining
  trap - EXIT
  rm -rf -- "$work"
  "$PUBLISH_TEST_CLI" -n "$ns" delete pod "$name" --ignore-not-found --timeout=75s
  remaining=$("$PUBLISH_TEST_CLI" -n "$ns" get pod "$name" --ignore-not-found -o name)
  test -z "$remaining"
  exit "$status"
}
trap cleanup EXIT
jq -n --arg name "$name" --arg image "$image" '{
  apiVersion:"v1",kind:"Pod",metadata:{name:$name,labels:{"app.kubernetes.io/name":"opensandbox-publish-check"}},
  spec:{automountServiceAccountToken:false,enableServiceLinks:false,activeDeadlineSeconds:900,
    terminationGracePeriodSeconds:1,restartPolicy:"Never",
    nodeSelector:{"opensandbox.io/runtime":"gvisor","kubernetes.io/arch":"amd64"},
    tolerations:[{key:"opensandbox.io/runtime",value:"gvisor",effect:"NoSchedule",operator:"Equal"}],
    volumes:[{name:"images",emptyDir:{sizeLimit:"128Mi"}}],
    containers:[{name:"check",image:$image,command:["sleep","900"],
      resources:{requests:{cpu:"100m",memory:"64Mi","ephemeral-storage":"256Mi"},
        limits:{cpu:"1",memory:"256Mi","ephemeral-storage":"512Mi"}},
      volumeMounts:[{name:"images",mountPath:"/images"}]}]}}' | k create -f -
k wait --timeout=360s --for=condition=Ready "pod/$name"

mkdir "$work/opensandbox"
dd if=/dev/urandom of="$work/opensandbox/payload" bs=1048576 count=24 status=none
tar czf "$work/base.tgz" -C "$work" opensandbox
sha=$(sha256sum "$work/base.tgz")
sha=${sha%% *}
content=$(sha256sum "$work/opensandbox/payload")
echo "实际传输 $(stat -c %s "$work/base.tgz") 字节"

# 第一块先截断送往真实 Pod 的输入，再让完整写入成功但客户端丢掉回执。
# 通过后续块和整包校验同时确认两种故障均只重发该块。
cat >"$work/interrupt" <<'SH'
#!/usr/bin/env bash
set -eu
if [[ $3 == exec && ${4:-} == -i ]]; then
  if [[ ! -e "$PUBLISH_TEST_DIR/short" ]]; then
    touch "$PUBLISH_TEST_DIR/short"
    head -c 1024 | "$PUBLISH_TEST_CLI" "$@"
    exit 0
  elif [[ ! -e "$PUBLISH_TEST_DIR/lost" ]]; then
    "$PUBLISH_TEST_CLI" "$@"
    touch "$PUBLISH_TEST_DIR/lost"
    exit 1
  fi
fi
exec "$PUBLISH_TEST_CLI" "$@"
SH
chmod 0700 "$work/interrupt"
kubectl=$work/interrupt
upload_package "$work/base.tgz" /tmp/check.tgz
kubectl=$PUBLISH_TEST_CLI
test -f "$work/short" && test -f "$work/lost" || exit 1
echo 'PASS 截断分块与已落盘回执丢失后重试'

bad=$(printf '%064d' 0)
if install_package base "$bad" /tmp/check.tgz >"$work/negative" 2>&1; then
  echo '错误摘要意外通过' >&2
  exit 1
fi
grep -q FAILED "$work/negative"
k exec "$name" -- sh -ec 'test ! -e "/images/base/$1"; cp /tmp/check.tgz /tmp/twin.tgz' sh "$bad"
echo 'PASS 整包摘要不符时拒绝解包'

install_package base "$sha" /tmp/check.tgz >"$work/one" & first=$!
install_package base "$sha" /tmp/twin.tgz >"$work/two" & second=$!
wait "$first"
wait "$second"
cat "$work/one" "$work/two" | sort >"$work/result"
cat "$work/result"
test "$(cat "$work/result")" = "$(printf '发布 base\n复用 base\n' | sort)"
k exec "$name" -- sh -ec '
  test -f "/images/base/$1/ready"
  test ! -e "/images/base/$1/$1"
  test "$(ls -A /images/base)" = "$1"
  echo "$2  /images/base/$1/opensandbox/payload" | sha256sum -c -
' sh "$sha" "${content%% *}"
rm "$work/base.tgz"
test "$(publish base "$sha")" = "复用 base"
echo 'PASS 同摘要并发只发布一次，后续直接复用，解包内容与原数据一致'
