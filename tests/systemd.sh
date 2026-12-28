#!/usr/bin/env bash
# 验收只操作自己生成的随机命名空间和 /run 下三个临时单元，不启用服务、不重启主机。
set -Eeuo pipefail
trap 'echo "systemd 验收失败，第 $LINENO 行" >&2' ERR
umask 077
cd "$(dirname "$0")/.."
bin=$PWD/target/debug/opensandbox
[[ $EUID == 0 && -d /run/systemd/system && -x $bin && -s .cache/image ]]
export PATH="$PWD/.cache/tools/bin:$PATH"
unset OPENSANDBOX_DATABASE_URL OPENSANDBOX_REDIS_URL OPENSANDBOX_TLS_PUBLIC_PORT OPENSANDBOX_TEST_SMTP OPENSANDBOX_ONCALL_PORT OPENSANDBOX_OTLP_PORT
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state}" OPENSANDBOX_NODE=node-local OPENSANDBOX_WITH_MONITOR=0 OPENSANDBOX_DB_MODE=external
suffix=$(openssl rand -hex 6)
prefix=opensandbox-test-$suffix
export OPENSANDBOX_NAMESPACE="opensandbox_test_$suffix"
run="$OPENSANDBOX_STATE/runs/$OPENSANDBOX_NAMESPACE"
units=("$prefix-worker.service" "$prefix-exporter.service" "$prefix-api.service")
# 跳过已占用的端口组，绝不干预现有监听者。
start=$((RANDOM % 25))
for ((offset=0; offset<25; offset++)); do
  base=$((21900 + (start + offset) % 25 * 4))
  [[ -n $(ss -H -lnt "( sport >= :$base and sport <= :$((base+3)) )") ]] || break
done
if (( offset==25 ));then echo '21900–21999 无连续四个空闲演练端口' >&2;exit 1;fi
export OPENSANDBOX_PORT=$base OPENSANDBOX_WORKER_PORT=$((base+1)) OPENSANDBOX_EXPORTER_PORT=$((base+2)) OPENSANDBOX_TLS_PORT=$((base+3))
export OPENSANDBOX_URL=http://127.0.0.1:$base
[[ -z $(ss -H -lnt "( sport >= :$base and sport <= :$OPENSANDBOX_TLS_PORT )") ]]
[[ ! -e $run ]]
ctl() { systemctl --system --no-pager "$@"; }
absent() {
  local unit
  for unit in "${units[@]}"; do
    [[ ! -e /run/systemd/system/$unit && ! -L /run/systemd/system/$unit ]]
    [[ $(ctl show "$unit" -p LoadState --value) == not-found ]]
  done
}
absent
mkdir -p "$run"
manual=0
cleanup() {
  local result=$?
  trap - EXIT
  [[ $OPENSANDBOX_NAMESPACE == "opensandbox_test_$suffix" && $suffix =~ ^[a-f0-9]{12}$ ]]
  if [[ -d $run/systemd ]]; then ./opensandbox systemd uninstall; fi
  if (( manual )); then "$bin" down; fi
  absent
  "$bin" clean-test
  [[ ! -e $run && -z $(ss -H -lnt "( sport >= :$base and sport <= :$OPENSANDBOX_TLS_PORT )") ]]
  if (( result == 0 )); then echo 'PASS 三个临时单元、测试空间和端口均已回收'; fi
  exit "$result"
}
trap cleanup EXIT
denied() {
  if "$@" >/dev/null 2>&1; then echo '错误地允许了冲突操作' >&2; exit 1; fi
}
access() {
  local link
  ./opensandbox status >/dev/null
  link=$(./opensandbox link)
  [[ $link == "$OPENSANDBOX_URL/sandbox/instances#login="?* ]]
  link=$(./opensandbox admin)
  [[ $link == "$OPENSANDBOX_URL/admin#login="?* ]]
}
# 只向当前随机实例发送演示凭证，复用验收客户端的实例校验。日志不输出鉴权信息。
session() {
  ( cd tests
    SID="${sid:-}" PHASE="$1" node --input-type=module <<'NODE'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client } from './runtime.mjs'
const { SID, PHASE } = process.env
const owner = await client()
try {
  const phase = Number(PHASE)
  let box
  if (!phase) {
    box = await Sandbox.create('base', { ...owner.opts, timeoutMs:300000 })
    await box.files.write('systemd-check', 'persist')
    console.log(box.sandboxId)
  } else {
    const row = await owner.ui('sandboxes/' + SID)
    assert.equal(row.state, phase === 1 ? 'running' : 'paused')
    if (phase > 1) assert.ok(!row.populated && row.snapshotBytes > 0)
    box = await Sandbox.connect(SID, owner.opts)
  }
  const code = await box.runCode(phase ? '++counter' : 'let counter = 0; counter', { language:'javascript' })
  assert.equal(code.text, String(phase))
  assert.equal(await box.files.read('systemd-check'), 'persist')
  if (phase === 4) await owner.remove(SID)
} catch(e) {
  console.error('SDK 校验失败', PHASE, e.name, e.status)
  process.exitCode = 1
} finally { await owner.logout() }
process.exit(process.exitCode || 0)
NODE
  )
}
crash() {
  local unit=$1 port=$2 pidfile=$3 before after
  [[ $(ctl show "$unit" -p FragmentPath --value) == "/run/systemd/system/$unit" ]]
  read -r before _ < "$run/$pidfile"
  [[ $before =~ ^[1-9][0-9]*$ && $(ctl show "$unit" -p MainPID --value) == "$before" ]]
  ctl kill --signal=SIGKILL --kill-whom=main "$unit"
  for _ in {1..150}; do
    after=$(ctl show "$unit" -p MainPID --value)
    if [[ $after != 0 && $after != "$before" ]] && ctl is-active --quiet "$unit" &&
       curl -fs --noproxy '*' --max-time 2 "http://127.0.0.1:$port/readyz" -o /dev/null; then
      [[ $(cut -d' ' -f1 "$run/$pidfile") == "$after" && $(ctl show "$unit" -p NRestarts --value) -ge 1 ]]
      echo "PASS $unit 异常退出后重新就绪"
      return
    fi
    sleep .2
  done
  return 1
}

echo "验收空间 $OPENSANDBOX_NAMESPACE，端口 $base 到 $OPENSANDBOX_TLS_PORT"
# 相同端口不得安装。伪造的旧 PID 记录指向本脚本，安装时只能按启动时刻和进程身份判为失效。
denied env OPENSANDBOX_WORKER_PORT="$OPENSANDBOX_PORT" ./opensandbox systemd install
# 私有配置写入中途失败也必须回滚，不能留下阻断手动模式的标记。
denied env OPENSANDBOX_REGION="bad'entry" ./opensandbox systemd install
[[ ! -e $run/systemd ]]
absent
printf '%s 1\n' "$$" > "$run/serve-$OPENSANDBOX_PORT.pid"
export OPENSANDBOX_RUNSC_CONTROL="${OPENSANDBOX_RUNSC_CONTROL:-1}"
./opensandbox systemd install
./opensandbox systemd install
grep -Fqx "OPENSANDBOX_RUNSC_CONTROL='$OPENSANDBOX_RUNSC_CONTROL'" "$run/systemd/env"
./opensandbox systemd status >/dev/null
[[ $(stat -c '%u %a' "$run/systemd/env") == '0 600' ]]
access
( unset OPENSANDBOX_PORT OPENSANDBOX_WORKER_PORT OPENSANDBOX_EXPORTER_PORT OPENSANDBOX_WITH_MONITOR; access )
denied ./opensandbox down
denied "$bin" worker-down
denied "$bin" api-up
sid=$(session 0)
[[ $sid =~ ^rl-[a-f0-9]+$ ]]
crash "${units[2]}" "$OPENSANDBOX_PORT" "serve-$OPENSANDBOX_PORT.pid"
crash "${units[1]}" "$OPENSANDBOX_EXPORTER_PORT" "exporter-$OPENSANDBOX_PORT.pid"
crash "${units[0]}" "$OPENSANDBOX_WORKER_PORT" "worker-$OPENSANDBOX_NODE.pid"
access
session 1
./opensandbox systemd restart
session 2
./opensandbox systemd stop
denied ./opensandbox start
./opensandbox systemd start
session 3
echo 'PASS 服务重启和停启保留会话、变量和工作盘'
./opensandbox systemd uninstall
absent
manual=1
./opensandbox start
denied ./opensandbox systemd install
access
session 4
./opensandbox down
manual=0
echo 'PASS 手动模式与托管模式互斥，卸载后可手动恢复原会话'
