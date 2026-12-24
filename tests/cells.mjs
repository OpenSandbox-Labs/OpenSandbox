// 正式 SDK 通过真实请求驱动。首帧的消费方写入回执，解释器等到它才允许完成。
import { Sandbox } from '@e2b/code-interpreter'
import { createHash } from 'node:crypto'
import { client, root, assert, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE ?? '', /^opensandbox_test_[a-f0-9]+$/)
const owner = await client()
const options = { ...owner.opts, timeoutMs: 300_000, lifecycle: { onTimeout: 'pause', autoResume: true } }
let box, clean

async function check(name, test) {
  await test()
  console.log('PASS ' + name)
}

async function raw(path, body, token = box.envdAccessToken, status = 200) {
  const response = await fetch(root + path, {
    method: 'POST', signal: AbortSignal.timeout(15_000), redirect: 'error',
    headers: { 'content-type': 'application/json', 'e2b-sandbox-id': box.sandboxId,
      'x-access-token': token, 'e2b-traffic-access-token': box.trafficAccessToken },
    body: JSON.stringify(body),
  })
  const data = await response.text()
  assert.equal(response.status, status, path)
  return data.trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
}

const context = async id => (await box.listCodeContexts()).find(c => c.id === id)
const execute = async (code, opts) => {
  const output = await box.runCode(code, opts)
  assert.equal(output.error, undefined, JSON.stringify(output.error))
  return output
}
try {
  box = await Sandbox.create('code-interpreter-v1', options)
  const py = await box.createCodeContext({ language: 'python' })
  const js = await box.createCodeContext({ language: 'javascript' })
  const ts = await box.createCodeContext({ language: 'typescript' })

  await check('Python 首帧先于结束，stderr 按序，命令读取同一工作盘', async () => {
    let receipt = false, stderr = ''
    const events = []
    const out = await execute(String.raw`
import os, sys, time
count = 41
handle = open('ledger', 'w+')
handle.write('A')
handle.flush()
print('first', flush=True)
print('warn-a', file=sys.stderr)
for _ in range(200):
    if os.path.exists('receipt'):
        break
    time.sleep(.04)
assert open('receipt').read() == 'ack'
print('warn-b', file=sys.stderr)
{'count': count, 'uid': os.getuid(), 'env': os.environ['CELL_ENV']}
`, {
      context: py, envs: { CELL_ENV: 'temporary' },
      onStdout: async ({ line }) => {
        events.push(line)
        if (!receipt && events.join('').includes('first')) {
          receipt = true
          assert.equal((await context(py.id)).state, 'running')
          await box.files.write('receipt', 'ack')
        }
      },
      onStderr: ({ line }) => { stderr += line },
    })
    assert.equal(receipt, true)
    assert.equal(events.join(''), 'first\n')
    assert.equal(stderr, 'warn-a\nwarn-b\n')
    assert.deepEqual(out.results.at(-1).json, { count: 41, uid: 1000, env: 'temporary' })
    assert.equal(out.executionCount, 1)
    assert.equal((await box.commands.run('cat ledger receipt')).stdout, 'Aack')
    assert.equal((await execute("count += 1; (count, os.getenv('CELL_ENV'))", { context: py })).text, '(42, None)')
  })

  await check('JavaScript 执行中输出，TypeScript 独立持久作用域，返回 JSON', async () => {
    let observed
    const out = await execute("console.log('js-first'); const start=Date.now(); while (Date.now()-start<1200) {} console.error('late'); const x={value:42}; x", {
      context: js,
      onStdout: async ({ line }) => {
        assert.equal(line, 'js-first\n')
        observed = (await context(js.id)).state
      },
    })
    assert.equal(observed, 'running')
    assert.deepEqual(out.logs.stderr, ['late\n'])
    assert.deepEqual(out.results[0].json, { value: 42 })
    assert.equal((await execute('const read = () => x.value; read()', { context: js })).text, '42')
    const one = await execute('const x: number = 19; x', { context: ts })
    assert.equal(one.text, '19')
    const two = await execute('const add = (n: number): number => n + 23; add(x)', { context: ts })
    assert.equal(two.text, '42')
    assert.equal(two.executionCount, 2)
    const frames = await raw('/execute', { context_id: js.id, code: '({items:[0,false,null,"中文"],status:"ready"})' })
    assert.deepEqual(frames.map(f=>f.type),['number_of_executions','result','done'])
    assert.deepEqual(frames[1].json,{items:[0,false,null,'中文'],status:'ready'})
    assert.equal(frames.at(-1).status,'ok')
    assert.equal(frames[0].execution_id,frames.at(-1).execution_id)
    await raw('/execute', { language: 'unsupported', code: '1' }, undefined, 400)
  })

  await check('Python 默认 UTF-8 与文件 API 双向读写', async () => {
    await box.files.write('qa.txt', '中文输入')
    const result = await execute(`with open('qa.txt') as f:
    data = f.read()
with open('qa.txt', 'w') as f:
    f.write(data + '与输出')
[f.encoding.lower(), data]`, { context: py })
    assert.deepEqual(result.results.at(-1).json, ['utf-8', '中文输入'])
    assert.equal(await box.files.read('qa.txt'), '中文输入与输出')
  })

  await check('富结果、末值、异常栈、输出与结果配额', async () => {
    const results = []
    const rich = await execute("class Picture:\n    def _repr_svg_(self): return '<svg xmlns=\"http://www.w3.org/2000/svg\"/>'\ndisplay(Picture())\n[1,2,3]", {
      context: py, onResult: result => { results.push(result) },
    })
    assert.equal(rich.results.length, 2)
    assert.equal(results[0].isMainResult, false)
    assert.match(results[0].svg, /^<svg /)
    assert.deepEqual(results[1].json, [1, 2, 3])
    const failure = await box.runCode("print('before'); 1 / 0", { context: py })
    assert.equal(failure.logs.stdout.join(''), 'before\n')
    assert.equal(failure.error.name, 'ZeroDivisionError')
    assert.match(failure.error.traceback, /<cell>/)
    assert.match(failure.error.traceback, /\nZeroDivisionError: division by zero$/)
    for (const [code, ctx] of [["print('x'*65537)", py], ["'z'*70000", py],
      ["console.log('y'.repeat(65536))", js], ["'z'.repeat(70000)", js]]) {
      const output = await box.runCode(code, { context: ctx })
      assert.equal(output.error?.name, 'BufferError')
      assert.equal(output.text, undefined)
    }
    const many = await box.runCode("for _ in range(20): display('x'*52000)", { context: py })
    assert.equal(many.error?.name, 'BufferError')
    assert.ok(many.results.length > 0 && many.results.length < 20)
    assert.equal((await execute('read()', { context: js })).text, '42')
  })

  await check('按执行号独立取消，拒绝错上下文、旧请求和仅流量令牌', async () => {
    const wait = box.runCode("print('pending'); time.sleep(20); open('late','w').write('bad')", { context: py })
    const pending = await until(async () => (await context(py.id)).execution_id, '等待执行编号')
    const cancel = '/contexts/' + py.id + '/cancel'
    const payload = { execution_id: pending }
    await assert.rejects(box.runCode('count=0', { context: py }))
    await assert.rejects(box.restartCodeContext(py))
    await raw(cancel, payload, '', 404)
    await raw('/contexts/' + js.id + '/cancel', payload, undefined, 409)
    assert.equal((await execute('read()', { context: js })).text, '42')
    await raw(cancel, payload)
    assert.equal((await wait).error?.name, 'CancelledError')
    await raw(cancel, payload, undefined, 409)
    assert.equal((await execute('count', { context: py })).text, '42')
    assert.equal(await box.files.exists('late'), false)
  })

  await check('SDK 读超时取消对应单元，服务端墙钟超时后还能使用原内存', async () => {
    await assert.rejects(box.runCode("time.sleep(12); count=0", { context: py, timeoutMs: 250 }), /timed out|abort/i)
    await until(async () => (await context(py.id)).state === 'idle', '断流取消', 5)
    for (const [code, ctx] of [['time.sleep(12)', py], ['while(true){}', js]]) {
      const frames = await raw('/execute', { context_id: ctx.id, code, seconds: .45 })
      assert.equal(frames[0].type, 'number_of_executions')
      assert.equal(frames.at(-2).name, 'TimeoutError')
      assert.equal(frames.at(-1).type, 'done')
      assert.equal(frames.at(-1).status, 'error')
    }
    assert.equal((await execute('count', { context: py })).text, '42')
    assert.equal((await execute('read()', { context: js })).text, '42')
  })

  await check('四个代码流占满后仍可列出执行号和独立取消', async () => {
    const contexts = [py]
    for (let i = 0; i < 3; i++) contexts.push(await box.createCodeContext({ language: 'python' }))
    const tasks = contexts.map(ctx => box.runCode('import time; time.sleep(25)', { context: ctx }).catch(err => err))
    const active = await until(async () => {
      const jobs = (await box.listCodeContexts()).filter(c => c.state === 'running')
      return jobs.length === contexts.length && jobs
    }, '四个代码流运行')
    await raw('/execute', { code: '1' }, undefined, 429)
    for (const job of active) {
      await raw('/contexts/' + job.id + '/cancel', { execution_id: job.execution_id })
    }
    for (const output of await Promise.all(tasks)) assert.equal(output.error?.name, 'CancelledError')
    for (const ctx of contexts.slice(1)) await box.removeCodeContext(ctx)
    assert.equal((await execute('count', { context: py })).text, '42')
  })

  await check('撤权切断存量代码流，原工作区仍能继续', async () => {
    const key = await owner.ui('keys', { description: 'cells-stream' })
    let removed = false
    try {
      const guest = await Sandbox.connect(box.sandboxId, { ...owner.opts, apiKey: key.secret })
      let seen = ''
      const result = await guest.runCode("print('start'); time.sleep(1); print('private'); time.sleep(15)", {
        context: py,
        onStdout: async ({ line }) => {
          seen += line
          if (!removed && seen.includes('start')) {
            await owner.ui('keys/' + key.id, undefined, 'DELETE')
            removed = true
          }
        },
      })
      assert.equal(removed, true)
      assert.equal(seen, 'start\n')
      assert.equal(result.error?.name, 'PermissionError')
      await until(async () => (await context(py.id)).state === 'idle', '撤权取消', 5)
      assert.equal((await execute('count', { context: py })).text, '42')
    } finally {
      if (!removed) await owner.ui('keys/' + key.id, undefined, 'DELETE')
    }
  })

  await check('连续两次深暂停恢复 Python 文件描述符与多语言变量', async () => {
    for (const suffix of ['B', 'C']) {
      assert.equal(await box.pause(), true)
      await assert.rejects(box.listCodeContexts())
      assert.equal((await box.getInfo()).state, 'paused')
      box = await Sandbox.connect(box.sandboxId, owner.opts)
      const pyResult = await execute("handle.write('" + suffix + "'); handle.flush(); count", { context: py })
      assert.equal(pyResult.text, '42')
      assert.equal((await execute('read()', { context: js })).text, '42')
      assert.equal((await execute('add(x)', { context: ts })).text, '42')
    }
    assert.equal(await box.files.read('ledger'), 'ABC')
  })

  await check('前台代码阻止误停，空闲后缩零并继续使用原句柄', async () => {
    const path = '/sandboxes/' + box.sandboxId
    await owner.api(path, { autoPause: true, idleSeconds: 2, protectBackground: false }, 'PATCH')
    const seconds = process.env.OPENSANDBOX_LONG === '1' ? 17 : 4
    assert.equal((await execute('time.sleep(' + seconds + '); count', { context: py })).text, '42')
    await until(async () => {
      const row = await owner.api(path, undefined, 'GET', {}, [409])
      return row.state === 'paused'
    }, '等待解释器空闲暂停')
    await owner.api(path, { idleSeconds: 60, protectBackground: true }, 'PATCH')
    assert.equal((await execute('handle.tell()', { context: py })).text, '3')
  })

  await check('解释器未响应时只中断该上下文，明确重启后恢复服务', async () => {
    const isolated = await box.createCodeContext({ language: 'python' })
    const frames = await raw('/execute', {
      code: 'import signal,time; signal.signal(signal.SIGALRM, signal.SIG_IGN); time.sleep(20)',
      context_id: isolated.id, seconds: .6,
    })
    assert.equal(frames.at(-2).name, 'TimeoutError')
    assert.equal((await context(isolated.id)).state, 'interrupted')
    await assert.rejects(box.runCode('1', { context: isolated }))
    assert.equal((await execute('count', { context: py })).text, '42')
    await box.restartCodeContext(isolated)
    assert.equal((await execute('40+2', { context: isolated })).text, '42')
    await box.removeCodeContext(isolated)
  })

  await check('离线包经摘要校验后在冷启动实例复现，独立重启清内存并保留文件', async () => {
    // 使用镜像内固定的标准库模块打包，整个测试无需访问包仓库。
    await execute("import zipfile\nwith zipfile.ZipFile('offline.zip','w') as z:\n    z.write('/usr/lib/python3.12/colorsys.py','pinned_colors.py')", { context: py })
    await box.commands.run('sha256sum offline.zip > offline.sha256')
    const usePackage = "import sys; sys.path.insert(0,'/home/user/offline.zip'); import pinned_colors; pinned_colors.rgb_to_hsv(1,0,0)"
    const original = (await execute(usePackage, { context: py })).text
    await box.restartCodeContext(py)
    const fresh = await box.runCode('count', { context: py })
    assert.equal(fresh.error?.name, 'NameError')
    assert.equal(fresh.executionCount, 1)
    assert.equal(await box.files.read('ledger'), 'ABC')
    await box.commands.run('sha256sum -c offline.sha256')
    assert.equal((await execute(usePackage, { context: py })).text, original)
    assert.equal((await execute('read()', { context: js })).text, '42')
    const zipped = await box.files.read('offline.zip', { format: 'bytes' })
    const checksum = await box.files.read('offline.sha256')
    const digest = createHash('sha256').update(zipped).digest('hex')
    assert.equal(checksum.trim().split(/\s+/)[0],digest)
    await box.removeCodeContext(py)
    await assert.rejects(box.runCode('1', { context: py }))
    assert.equal(await box.kill(), true)
    box = undefined
    clean = await Sandbox.create('code-interpreter-v1', options)
    assert.equal(await clean.files.exists('offline.zip'), false)
    assert.equal(await clean.files.exists('ledger'), false)
    assert.equal((await clean.runCode('import pinned_colors')).error?.name, 'ModuleNotFoundError')
    // 先传入破损包，按客户端留存的摘要拒绝加载，再用原始字节恢复。
    const damaged = Uint8Array.from(zipped)
    damaged[0] ^= 1
    await clean.files.write('offline.zip', damaged.buffer, { useOctetStream: true })
    await clean.files.write('offline.sha256', checksum)
    await assert.rejects(clean.commands.run('sha256sum -c offline.sha256'), {exitCode: 1})
    await clean.files.write('offline.zip', Uint8Array.from(zipped).buffer, { useOctetStream: true })
    await clean.commands.run('sha256sum -c offline.sha256')
    assert.equal((await clean.runCode(usePackage)).text, original)
  })
} finally {
  if (box) await owner.remove(box.sandboxId)
  if (clean) await owner.remove(clean.sandboxId)
  await owner.logout()
}
await import('./shell.mjs')
// SDK 持有复用 HTTP 连接，所有资源清理成功后及时交还共享的测试端口。
process.exit(0)
