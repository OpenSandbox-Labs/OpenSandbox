#!/usr/bin/env node
// 只通过官方 E2B JavaScript SDK 验收真实服务；不使用 mock，也不跳过任何能力。
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { CommandExitError, Sandbox, SandboxNotFoundError } from '@e2b/code-interpreter'

const apiKey = process.env.E2B_API_KEY
const opensandboxUrl = (process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789').replace(/\/+$/, '')

if (!apiKey) {
  console.error('缺少 E2B_API_KEY；脚本不会连接服务，也不会打印密钥。')
  process.exit(2)
}

let opensandbox
try {
  opensandbox = new URL(opensandboxUrl)
} catch {
  console.error(`OPENSANDBOX_URL 不是合法 URL：${opensandboxUrl}`)
  process.exit(2)
}
if (!['http:', 'https:'].includes(opensandbox.protocol)) {
  console.error('OPENSANDBOX_URL 必须是 http 或 https URL。')
  process.exit(2)
}

const opts = {
  apiKey,
  apiUrl: opensandboxUrl,
  sandboxUrl: opensandboxUrl,
  requestTimeoutMs: process.env.OPENSANDBOX_EXECUTOR === "kubernetes" ? 240_000 : 30_000,
}

const runId = randomUUID()
const dir = `/home/user/.opensandbox-acceptance-${runId}`
const textPath = `${dir}/hello.txt`
const binaryPath = `${dir}/raw.bin`
const snapshotName = `opensandbox-js-${runId}`
const createdSandboxes = new Set()
const createdSnapshots = new Set()

let passed = 0

function redact(error) {
  const text = error instanceof Error ? `${error.name}: ${error.message}` : String(error)
  return text.split(apiKey).join('[redacted]')
}

function trackSandbox(box) {
  createdSandboxes.add(box.sandboxId)
  return box
}

async function check(name, fn) {
  try {
    await fn()
    passed += 1
    console.log(`PASS ${name}`)
  } catch (error) {
    throw new Error(`${name}: ${redact(error)}`, { cause: error })
  }
}

async function sleep(ms) {
  await new Promise((resolve) => setTimeout(resolve, ms))
}

async function waitFor(predicate, description, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (await predicate()) return
    await sleep(100)
  }
  throw new Error(`等待超时：${description}`)
}

async function allPages(paginator) {
  const items = []
  while (paginator.hasNext) {
    items.push(...(await paginator.nextItems()))
  }
  return items
}

async function cleanup() {
  const errors = []
  // 只回收本脚本记录的资源；销毁后再次 kill 的 404 属于正常幂等结果。
  for (const sandboxId of createdSandboxes) {
    try {
      await Sandbox.kill(sandboxId, opts)
    } catch (error) {
      const text = redact(error)
      if (!text.includes('404') && !text.includes('NotFound')) {
        errors.push(`清理沙盒 ${sandboxId} 失败：${text}`)
      }
    }
  }
  for (const snapshotId of createdSnapshots) {
    try {
      await Sandbox.deleteSnapshot(snapshotId, opts)
    } catch (error) {
      const text = redact(error)
      if (!text.includes('404') && !text.includes('NotFound')) {
        errors.push(`清理快照 ${snapshotId} 失败：${text}`)
      }
    }
  }
  return errors
}

async function main() {
  console.log(`OpenSandbox JavaScript SDK 验收：${opensandboxUrl}，SDK 2.8.3，run=${runId}`)

  let box
  let restored
  let context
  let snapshot

  await check('控制面可访问且密钥可用', async () => {
    const page = Sandbox.list({ ...opts, limit: 1 })
    await page.nextItems()
  })

  await check('创建沙盒并携带元数据、超时和生命周期', async () => {
    box = trackSandbox(
      await Sandbox.create('code-interpreter-v1', {
        ...opts,
        metadata: { opensandbox_acceptance: runId },
        timeoutMs: 600_000,
        lifecycle: { onTimeout: 'pause', autoResume: true },
      }),
    )
    const info = await box.getInfo()
    assert.equal(info.sandboxId, box.sandboxId)
    assert.equal(info.metadata.opensandbox_acceptance, runId)
    assert.equal(info.state, 'running')
    assert.ok(info.envdVersion)
    assert.equal(info.lifecycle?.onTimeout, 'pause')
    assert.equal(info.lifecycle?.autoResume, true)
  })

  await check('列表包含当前沙盒', async () => {
    const rows = await allPages(Sandbox.list({ ...opts, query: { state: ['running'] }, limit: 50 }))
    const found = rows.find((row) => row.sandboxId === box.sandboxId)
    assert.ok(found, '列表未返回刚创建的沙盒')
    assert.equal(found.state, 'running')
  })

  await check('setTimeout 延长租约', async () => {
    const before = await box.getInfo()
    await box.setTimeout(900_000)
    const after = await box.getInfo()
    assert.ok(after.endAt.getTime() > before.endAt.getTime(), 'endAt 未随 setTimeout 延长')
  })

  await check('文件目录创建与幂等语义', async () => {
    assert.equal(await box.files.makeDir(dir), true)
    assert.equal(await box.files.makeDir(dir), false)
  })

  await check('文本文件写入/读取', async () => {
    const info = await box.files.write(textPath, 'hello opensandbox\n')
    assert.equal(info.path, textPath)
    assert.equal(await box.files.read(textPath), 'hello opensandbox\n')
  })

  await check('二进制文件写入/读取', async () => {
    const input = new Uint8Array([0, 1, 2, 250, 255])
    await box.files.write(binaryPath, input.buffer, { useOctetStream: true })
    assert.deepEqual(Array.from(await box.files.read(binaryPath, { format: 'bytes' })), Array.from(input))
  })

  await check('文件列表、属性与存在性', async () => {
    const names = (await box.files.list(dir)).map((entry) => entry.name).sort()
    assert.deepEqual(names, ['hello.txt', 'raw.bin'])
    const info = await box.files.getInfo(textPath)
    assert.equal(info.name, 'hello.txt')
    assert.equal(info.size, Buffer.byteLength('hello opensandbox\n'))
    assert.equal(info.type, 'file')
    assert.equal(await box.files.exists(textPath), true)
    assert.equal(await box.files.exists(`${dir}/missing.txt`), false)
  })

  await check('文件重命名与删除', async () => {
    const renamed = `${dir}/renamed.txt`
    const info = await box.files.rename(textPath, renamed)
    assert.equal(info.path, renamed)
    assert.equal(await box.files.read(renamed), 'hello opensandbox\n')
    await box.files.remove(renamed)
    assert.equal(await box.files.exists(renamed), false)
    const trashDir = `${dir}/trash`
    await box.files.makeDir(trashDir)
    await box.files.write(`${trashDir}/x`, 'x')
    await box.files.remove(trashDir)
    assert.equal(await box.files.exists(trashDir), false)
  })

  await check('前台命令、环境变量、cwd 与 stderr', async () => {
    const result = await box.commands.run('printf "%s" "$MARKER"; printf err >&2; pwd', {
      cwd: '/home/user',
      envs: { MARKER: 'ok' },
    })
    assert.equal(result.exitCode, 0)
    assert.equal(result.stdout, 'ok/home/user\n')
    assert.equal(result.stderr, 'err')
  })

  await check('非零退出码映射', async () => {
    let error
    try {
      await box.commands.run('exit 17')
    } catch (caught) {
      error = caught
    }
    assert.ok(error instanceof CommandExitError, '非零退出没有抛出 CommandExitError')
    assert.equal(error.exitCode, 17)
  })

  await check('后台命令可列出、可终止', async () => {
    const handle = await box.commands.run('sleep 30', { background: true })
    // 先挂住 wait()，避免 SIGKILL 后的非零结束变成未处理的 Promise 拒绝。
    const completion = handle.wait().catch((error) => error)
    try {
      await waitFor(
        async () => (await box.commands.list()).some((process) => process.pid === handle.pid),
        '后台进程出现在 commands.list',
      )
      assert.equal(await box.commands.kill(handle.pid), true)
      await waitFor(
        async () => !(await box.commands.list()).some((process) => process.pid === handle.pid),
        '后台进程从 commands.list 消失',
      )
      await Promise.race([
        completion,
        sleep(5_000).then(() => {
          throw new Error('后台命令被终止后未收到结束帧')
        }),
      ])
    } finally {
      await handle.disconnect().catch(() => undefined)
    }
  })

  await check('后台命令流式输出与结束帧', async () => {
    const handle = await box.commands.run('printf bg-ok; sleep 0.2', { background: true })
    const result = await handle.wait()
    assert.equal(result.exitCode, 0)
    assert.equal(result.stdout, 'bg-ok')
  })

  await check('4 个流占满后仍能输入、续租和终止，不能再启动或订阅', async () => {
    const handles = []
    const outputs = []
    const opts = {timeoutMs:0,onStdout:chunk=>outputs.push(chunk)}
    const h = await box.commands.run('cat',{...opts,background:true,stdin:true})
    handles.push(h)
    const completions = [h.wait().catch(err=>err)]
    try {
      for (let i=0;i<3;i++){
        const observer = await box.commands.connect(h.pid,opts)
        handles.push(observer)
        completions.push(observer.wait().catch(err=>err))
      }
      await assert.rejects(box.commands.connect(h.pid,{timeoutMs:1500}), /队列|resource.exhausted|429|rate limit/i)
      await assert.rejects(box.commands.run('echo forbidden',{timeoutMs:1500}), /队列|resource.exhausted|429|rate limit/i)
      await h.sendStdin('queue-ready\n')
      await waitFor(()=>outputs.join('').split('queue-ready').length>=5,'四个读者收到同一输入')
      await box.setTimeout(600000)
      assert.equal(await box.commands.kill(h.pid),true)
      const results=await Promise.race([Promise.all(completions),sleep(5000).then(()=>[])])
      assert.equal(results.length,4)
      assert.ok(results.every(r=>r.exitCode===137))
    } finally {
      await Promise.all(handles.map(t=>t.disconnect().catch(()=>undefined)))
    }
  })

  await check('未消费 stdin 的任务返回背压，仍可终止并继续运行',async()=>{
    const h=await box.commands.run('sleep 30',{background:true,stdin:true,timeoutMs:0})
    const completion=h.wait().catch(e=>e)
    try {
      await assert.rejects(h.sendStdin('x'.repeat(256*1024),{requestTimeoutMs:4000}),/409|already.exists|冲突|处理|操作|输入|进程|请求/i)
      assert.equal(await box.commands.kill(h.pid),true)
      assert.equal((await completion).exitCode,137)
      assert.equal((await box.commands.run('printf next')).stdout,'next')
    } finally {
      await h.disconnect().catch(()=>undefined)
    }
  })

  await check('组长提前退出后继续约束尚未关闭管道的子进程',async()=>{
    const h=await box.commands.run('sleep 18 & exit 0',{background:true,timeoutMs:1400})
    await h.disconnect()
    await sleep(200)
    assert.ok((await box.commands.list()).some(p=>p.pid===h.pid))
    await waitFor(async()=>!(await box.commands.list()).some(p=>p.pid===h.pid),'管道与子进程随原期限回收',5000)
    const tail=await box.commands.connect(h.pid,{timeoutMs:2000})
    assert.equal((await tail.wait().catch(err=>err)).exitCode,124)
  })

  await check('普通命令越过旧输出上限后保留尾部和真实退出状态',async()=>{
    const result=await box.commands.run("head -c 65536 /dev/zero | tr '\\0' y; printf done")
    assert.equal(result.stdout,'y'.repeat(65536)+'done')
    assert.equal(result.exitCode,0)
  })

  await check('交互终端的尺寸、工作目录和断线重连', async () => {
    const enc = new TextEncoder()
    let data = ''
    const onData = chunk => { data += Buffer.from(chunk).toString() }
    let term = await box.pty.create({ rows: 25, cols: 93, onData, timeoutMs: 45000 })
    const pid = term.pid
    const send = text => box.pty.sendInput(pid, enc.encode(text + '\n'))
    try {
      await send("cd /tmp; export PHASE=41; tty; stty size; printf 'phase=%s\\n' \"$PHASE\"")
      await waitFor(() => data.includes('/dev/pts/') && data.includes('25 93') && data.includes('phase=41'), '交互终端建立')
      await term.disconnect()
      data = ''
      term = await box.pty.connect(pid, { onData, timeoutMs: 30000 })
      await box.pty.resize(pid, { rows: 38, cols: 112 })
      await send("stty size; printf '%s=%s\\n' \"$PWD\" \"$((PHASE+1))\"")
      await waitFor(() => data.includes('38 112') && data.includes('/tmp=42'), '使用原会话重新连入')
    } finally {
      await box.pty.kill(pid).catch(() => undefined)
      await term.disconnect().catch(() => undefined)
    }
  })

  await check('终端大输出后仍可读新内容，重连保留最近结果', async () => {
    const encoder = new TextEncoder()
    let recent = ''
    const onData = chunk => { recent = (recent + Buffer.from(chunk).toString()).slice(-2000) }
    let pty = await box.pty.create({rows:30,cols:90, onData, timeoutMs:0})
    try {
      const input = s => box.pty.sendInput(pty.pid, encoder.encode(s + '\n'))
      await input("head -c 614400 /dev/zero | tr '\\0' x; printf '\\nwindow=%s\\n' \"$((40+2))\"")
      await waitFor(()=>recent.includes('window=42'), '读取最新输出',12000)
      const pid = pty.pid
      await pty.disconnect()
      recent = ''
      pty = await box.pty.connect(pid,{onData,timeoutMs:0})
      await waitFor(()=>recent.includes('window=42'),'晚加入者取得尾部')
      await input('exit 0')
      assert.equal((await pty.wait()).exitCode,0)
    } finally {
      await box.pty.kill(pty.pid).catch(()=>undefined)
      await pty.disconnect().catch(()=>undefined)
    }
  })

  await check('多个读取者独立续读，短观察超时不终止原命令', async () => {
    const primary = await box.commands.run('printf one; sleep 1.5; printf two',{background:true,timeoutMs:0})
    const watcher = await box.commands.connect(primary.pid,{timeoutMs:5000})
    const impatient = await box.commands.connect(primary.pid,{timeoutMs:260})
    const short = await impatient.wait().then(v=>v.exitCode,()=>-1)
    assert.notEqual(short,0)
    const both = await Promise.all([primary.wait(),watcher.wait()])
    for (const r of both) { assert.equal(r.exitCode,0); assert.equal(r.stdout,'onetwo') }
  })

  await check('启动时指定的执行期限在客户端断线后仍生效',async ()=>{
    const h=await box.commands.run('sleep 40',{background:true,timeoutMs:900})
    await h.disconnect()
    await waitFor(async()=>!(await box.commands.list()).some(p=>p.pid===h.pid),'命令按时终止',5000)
  })

  if(process.env.OPENSANDBOX_LONG==='1') await check('超过 90 秒的无期限与显式期限任务均正常完成',async()=>{
    const handles = await Promise.all([0,120000].map(timeoutMs=>box.commands.run('sleep 95; printf done',{timeoutMs,background:true})))
    const results=await Promise.all(handles.map(h=>h.wait()))
    for(const r of results){assert.equal(r.exitCode,0);assert.equal(r.stdout,'done')}
  })

  await check('Python runCode 持久上下文', async () => {
    const first = await box.runCode('total = 41 + 1\ntotal')
    assert.equal(first.text, '42')
    assert.equal(first.error, undefined)
    const second = await box.runCode('total += 1\ntotal')
    assert.equal(second.text, '43')
  })

  await check('JavaScript runCode 持久上下文', async () => {
    const first = await box.runCode('const answer = 6 * 7; answer', { language: 'javascript' })
    assert.equal(first.text, '42')
    assert.equal(first.error, undefined)
    const second = await box.runCode('answer', { language: 'javascript' })
    assert.equal(second.text, '42')
  })

  await check('代码上下文创建、执行与列举', async () => {
    context = await box.createCodeContext({ language: 'python', cwd: '/home/user' })
    assert.ok(context.id)
    const first = await box.runCode('ctx = 7\nctx * 6', { context })
    assert.equal(first.text, '42')
    const contexts = await box.listCodeContexts()
    assert.ok(contexts.some((item) => item.id === context.id), 'listCodeContexts 未返回新建上下文')
  })

  await check('代码上下文重启后命名空间清空', async () => {
    const contextId = context.id
    await box.restartCodeContext(context)
    // Python 的 NameError 是命名空间已被清空的可观察证据。
    const afterRestart = await box.runCode('ctx', { context })
    assert.equal(afterRestart.error?.name, 'NameError')
    const fresh = await box.runCode('ctx = 9\nctx', { context })
    assert.equal(fresh.text, '9')
    await box.removeCodeContext(context)
    context = undefined
    await waitFor(
      async () => !(await box.listCodeContexts()).some((item) => item.id === contextId),
      '代码上下文从列表中消失',
    )
  })

  await check('资源指标按时间范围返回真实 cgroup 和工作盘样本', async () => {
    let samples
    await waitFor(async () => {
      samples = await box.getMetrics({ start: new Date(Date.now() - 60000), end: new Date() })
      return samples.length > 0
    }, '采集 CPU 增量', 15000)
    const m = samples.at(-1)
    assert.ok(m.timestamp.getTime() > Date.now() - 60000 && m.cpuCount > 0 && m.cpuUsedPct >= 0)
    assert.ok(m.memUsed > 0 && m.memTotal >= m.memUsed && m.memCache >= 0)
    assert.ok(m.diskUsed > 0 && m.diskTotal >= m.diskUsed)
  })

  await check('创建快照并出现在快照列表', async () => {
    // 显式 full 模式：验收不仅要求文件存在，还要求还原后的内存变量可读。
    snapshot = await box.createSnapshot({ name: snapshotName, mode: 'full' })
    createdSnapshots.add(snapshot.snapshotId)
    assert.ok(snapshot.snapshotId)
    if ((await box.getInfo()).state !== 'running') await box.connect()
    await waitFor(
      async () =>
        (
          await allPages(Sandbox.listSnapshots({ ...opts, sandboxId: box.sandboxId, limit: 50 }))
        ).some((item) => item.snapshotId === snapshot.snapshotId),
      '快照列表返回刚创建的快照',
    )
  })

  await check('从快照还原文件与 Python 内存', async () => {
    restored = trackSandbox(await Sandbox.create(snapshot.snapshotId, opts))
    assert.equal(await restored.files.exists(`${dir}/raw.bin`), true)
    const result = await restored.runCode('total')
    assert.equal(result.text, '43')
  })

  await check('删除快照', async () => {
    assert.equal(await restored.kill(), true)
    assert.equal(await Sandbox.deleteSnapshot(snapshot.snapshotId, opts), true)
    createdSnapshots.delete(snapshot.snapshotId)
    await waitFor(
      async () =>
        !(
          await allPages(Sandbox.listSnapshots({ ...opts, sandboxId: box.sandboxId, limit: 50 }))
        ).some((item) => item.snapshotId === snapshot.snapshotId),
      '快照从列表中消失',
    )
  })

  await check('长命令流的内部轮询不能唤醒已暂停的沙箱', async () => {
    const handle = await box.commands.run('sleep 60', { background: true })
    const completion = handle.wait().catch((error) => error)
    try {
      assert.equal(await box.pause(), true)
      await sleep(900)
      await assert.rejects(()=>box.commands.list())
      await assert.rejects(()=>box.commands.connect(handle.pid,{timeoutMs:500}))
      assert.equal((await box.getInfo()).state, 'paused')
    } finally {
      await handle.disconnect().catch(() => undefined)
      await Promise.race([completion, sleep(1_000)])
      box = await Sandbox.connect(box.sandboxId, opts)
      await box.commands.kill(handle.pid).catch(() => undefined)
    }
  })

  await check('暂停、重复暂停与状态', async () => {
    // 第二次 pause 必须得到 409->false，而不是被误判为成功。
    assert.equal(await box.pause(), true)
    assert.equal(await box.pause(), false)
    await waitFor(async () => (await box.getInfo()).state === 'paused', '沙盒进入 paused')
  })

  await check('连接唤醒并保留 Python 上下文', async () => {
    const awakened = await Sandbox.connect(box.sandboxId, opts)
    assert.equal(awakened.sandboxId, box.sandboxId)
    await waitFor(async () => (await awakened.getInfo()).state === 'running', '沙盒恢复 running')
    const result = await awakened.runCode('total + 1')
    assert.equal(result.text, '44')
    assert.equal(await awakened.kill(), true)
  })

  await check('销毁后查询返回未找到', async () => {
    await assert.rejects(
      () => Sandbox.getInfo(box.sandboxId, opts),
      (error) => error instanceof SandboxNotFoundError || error?.statusCode === 404,
    )
  })
}

let failure
try {
  await main()
  console.log(`\n通过 ${passed} 项检查。`)
} catch (error) {
  failure = error
  console.error(`\nFAIL ${redact(error)}`)
  console.error(`已通过 ${passed} 项检查。`)
}

const cleanupErrors = await cleanup()
for (const error of cleanupErrors) console.error(`FAIL ${error}`)
if (cleanupErrors.length) {
  console.error('清理未完成；不能把本次运行视为通过。')
  process.exit(1)
}
if (failure) process.exit(1)
process.exit(0)
