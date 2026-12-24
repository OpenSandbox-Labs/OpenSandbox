// 用官方 SDK 在两个真实 API 之间交替操作同一 Guest，不以重新执行脚本模拟持久进程。
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, testReplica, until } from './runtime.mjs'

const replica = await testReplica()
const owner = await client()
const second = { ...owner.opts, apiUrl: replica, sandboxUrl: replica }
let box
try {
  box = await Sandbox.create('base', { ...owner.opts, timeoutMs: 180000 })
  const once = code => owner.ui('sandboxes/'+box.sandboxId+'/tool',{type:'shell',code})
  for (const code of [124,125]) {
    const reply=await once('printf original >&2; exit '+code)
    assert.equal(reply.exitCode,code)
    assert.equal(reply.exitCause,'exit')
    assert.equal(Buffer.from(reply.stderr,'base64').toString(),'original')
  }
  const excess=await once("printf '%070000d' 1")
  assert.ok(excess.truncated && excess.exitCode===125 && excess.exitCause==='output_limit')
  const shell = await box.createCodeContext({ language: 'bash' })
  assert.equal(shell.language, 'bash')
  const key = await owner.ui('keys',{description:'只读写实例文件',policy:{sandboxID:box.sandboxId,actions:['files']}})
  try {
    const fileOnly = await Sandbox.connect(box.sandboxId,{...second,apiKey:key.secret})
    await assert.rejects(fileOnly.createCodeContext({language:'bash'}))
    await assert.rejects(fileOnly.runCode('touch denied',{context:shell}))
    assert.equal(await fileOnly.files.exists('denied'),false)
  } finally {
    await owner.ui('keys/'+key.id,undefined,'DELETE')
  }
  const info = async () => (await box.listCodeContexts()).find(c => c.id === shell.id)
  const run = async (code, opts = {}) => {
    const output = await box.runCode(code, { context: shell, ...opts })
    assert.equal(output.error, undefined, output.error?.name)
    const result = output.results.at(-1)
    assert.ok(result?.isMainResult)
    assert.equal(output.text, String(result.json.exitCode))
    return { ...result.json, stdout:output.logs.stdout.join(''), stderr:output.logs.stderr.join('') }
  }
  const raw = async (path, body, status=200) => {
    const r = await fetch(root + path, {
      method: 'POST', redirect:'error', signal:AbortSignal.timeout(8000),
      headers: { 'e2b-sandbox-id':box.sandboxId, 'x-access-token':box.envdAccessToken,
        'e2b-traffic-access-token':box.trafficAccessToken, 'content-type':'application/json' },
      body: JSON.stringify(body),
    })
    assert.equal(r.status, status)
    return (await r.text()).trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
  }
  const cwd = '/home/user/bash-work'
  const first = await run(`
if [[ $(id -u) != 1000 || -t 0 || -t 1 || -t 2 ]]; then exit 99; fi
mkdir bash-work && cd bash-work
printf '%s' "$$" > pid
export FLAVOR='沙箱 A'
n=39
show() { printf '%s/%s/%s' "$FLAVOR" "$n" "$1"; }
printf '001\\n中文'
printf 'warning' >&2
false`)
  assert.deepEqual(first, { exitCode:1, ended:false, cwd, stdout:'001\n中文', stderr:'warning' })
  assert.equal((await info()).cwd,cwd)
  box = await Sandbox.connect(box.sandboxId, second)
  const next = await run('rc=$?; ((++n)); show "$rc"')
  assert.equal(next.stdout,'沙箱 A/40/1')
  const payload = "single'quote $HOME $(touch unexpected)\nline"
  const scoped = await run('printf "%s" "$TEMP_VALUE"', {envs:{TEMP_VALUE:payload}})
  assert.equal(scoped.stdout,payload)
  assert.equal((await run('test -z "$TEMP_VALUE" && test ! -e unexpected')).exitCode,0)
  assert.equal((await box.commands.run('pwd; printf "%s" "$FLAVOR"')).stdout,'/home/user\n')
  const sibling = await box.runCode('printf "%s" "$FLAVOR"; pwd', {language:'bash'})
  assert.equal(sibling.logs.stdout.join(''),'/home/user\n')
  console.log('PASS 非 PTY Bash 保留函数、目录、环境和上一轮退出码，单次环境按字面量传递')

  for (const [i, opts] of [owner.opts,second].entries()) {
    assert.equal(await box.pause(),true)
    box = await Sandbox.connect(box.sandboxId,opts)
    const resumed = await run('[[ "$$" == "$(cat pid)" ]] || exit 99; ((++n)); show "$PWD"')
    assert.equal(resumed.stdout,'沙箱 A/'+(41+i)+'/'+cwd)
  }
  let observed = false
  const delivered = await run(`printf ready; for i in {1..100}; do [[ -f receipt ]] && break; sleep .04; done; cat receipt`, {
    onStdout: async ({line}) => {
      if (line === 'ready') {
        assert.equal((await info()).state,'running')
        await box.files.write('bash-work/receipt','ack')
        observed = true
      }
    },
  })
  assert.ok(observed)
  assert.equal(delivered.stdout,'readyack')
  // 标准输出用于即时文本，二进制制品通过文件 API 取回，避免终端字符集转换。
  const artifact = await run("printf '\\x00\\x01\\xff' > result.bin; printf '%08191d界' 0")
  assert.equal(artifact.stdout, '0'.repeat(8191)+'界')
  assert.deepEqual([...await box.files.read('bash-work/result.bin',{format:'bytes'})],[0,1,255])
  const large = await box.runCode("cd ..; printf '%070000d' 1", {context:shell})
  assert.equal(large.error?.name,'BufferError')
  assert.equal((await info()).cwd,'/home/user')
  assert.equal((await run('cd bash-work; show ok')).stdout,'沙箱 A/42/ok')
  console.log('PASS 跨副本两次完整暂停恢复同一 Bash 进程，首帧回执和大输出边界')

  // 强制 Bash 使用独立作业进程组。取消时要连同后台作业回收，不能影响另一个 Shell。
  const pending = box.runCode('set -m; (sleep 2; touch late) & echo $! > child; wait; touch late',{context:shell})
  const execution = await until(async()=> await box.files.exists('bash-work/child') && (await info()).execution_id,'等待 Bash 作业启动')
  await assert.rejects(box.runCode('n=0',{context:shell}))
  const cancel = '/contexts/'+shell.id+'/cancel'
  await raw(cancel,{execution_id:'old-request'},409)
  await raw(cancel,{execution_id:execution})
  assert.equal((await pending).error?.name,'CancelledError')
  assert.equal((await info()).state,'interrupted')
  const child=(await box.files.read('bash-work/child')).trim()
  assert.match(child,/^[1-9][0-9]*$/)
  await until(async()=> !(await box.commands.run("if [ -r /proc/"+child+"/cmdline ]; then cat /proc/"+child+"/cmdline; fi")).stdout,'后台作业退出',2)
  await box.restartCodeContext(shell)
  assert.equal((await run('pwd; printf "%s" "$FLAVOR"')).stdout,'/home/user\n')
  const events = await raw('/execute',{context_id:shell.id,code:'sleep 8; touch late',seconds:.35})
  assert.equal(events.at(-2).name,'TimeoutError')
  assert.equal(events.at(-1).status,'error')
  await box.restartCodeContext(shell)
  const exit = await run('exit 17')
  assert.equal(exit.exitCode,17)
  assert.equal(exit.ended,true)
  await assert.rejects(box.runCode('echo old',{context:shell}))
  await box.restartCodeContext(shell)
  const replaced=await run("exec bash -c 'sleep .2; printf tail; printf final >&2; exit 23'")
  assert.equal(replaced.exitCode,23)
  assert.equal(replaced.ended,true)
  assert.equal(replaced.stdout,'tail')
  assert.equal(replaced.stderr,'final')
  await box.removeCodeContext(shell)
  assert.equal(await box.files.read('bash-work/receipt'),'ack')
  assert.ok(!await box.files.exists('bash-work/late') && !await box.files.exists('late'))
  assert.equal((await box.runCode('printf still-alive',{language:'bash'})).logs.stdout.join(''),'still-alive')
  console.log('PASS 按执行号取消、命令超时、显式 exit 后禁止静默重建，保留工作盘和其他上下文')
} finally {
  if (box) await owner.remove(box.sandboxId)
  await owner.logout()
}
