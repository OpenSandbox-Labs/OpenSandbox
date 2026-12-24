// 真实双 API、独立 gVisor 子实例，SDK 操作父沙箱。报告只保留计量和结果，绝不写入密钥或原始输出。
import { Sandbox } from '@e2b/code-interpreter'
import { createHash, randomBytes, randomUUID } from 'node:crypto'
import { assert, client, request, root, save, sleep, testReplica, until } from './runtime.mjs'

const second = await testReplica()
const [owner, other, admin] = await Promise.all(['demo', 'other', 'admin'].map(client))
const digest = data => createHash('sha256').update(data).digest('hex')
const denied = (promise, status) => assert.rejects(promise, e => e.status === status)
// 运行时通用请求默认等 60 秒。创建和子任务要容纳冷启动，且不能将传输层超时当作执行超时。
const post = async (path, headers, body, base = root, signal = AbortSignal.timeout(300_000)) => {
  const response = await fetch(base + path, {
    method: 'POST', headers: { ...headers, 'content-type': 'application/json' },
    body: JSON.stringify(body), redirect: 'error', signal,
  })
  if (!response.ok) throw Object.assign(new Error('POST ' + path + ' HTTP ' + response.status), { status: response.status })
  return response.json()
}
const usage = async () => {
  const q = (await owner.ui('quota')).teams.find(t => t.id === 'demo').usage
  return Object.fromEntries(['active', 'sessions', 'cpuCount', 'memoryMB', 'diskSizeMB',
    'concurrency', 'createConcurrency', 'commandConcurrency'].map(k => [k, q[k]]))
}
const report = { before: await usage(), cases: [] }
const keys = []
const issue = async config => {
  const key = await owner.ui('keys', { description: '子任务验收', ...config })
  keys.push(key.id)
  return { 'x-api-key': key.secret }
}
const simple = { argv: ['node', '-e', 'console.log(42)'] }
// 两个进程在相同路径与端口操作各自的命名空间。后代脱离进程组后，取消也必须回收整个实例。
const sibling = `import assert from 'node:assert/strict'
import { readFileSync, writeFileSync, existsSync, chmodSync, unlinkSync, readdirSync } from 'node:fs'
import { spawn } from 'node:child_process'
import { createServer } from 'node:net'
import { once } from 'node:events'
import { setTimeout as sleep } from 'node:timers/promises'
const [self, peer, delay] = process.argv.slice(2)
const input = '/mnt/inputs/in/raw.bin'
const bytes = readFileSync(input)
assert.equal(process.getuid(), 1000)
assert.equal(process.cwd(), '/home/user')
assert.ok(!process.env.PARENT_TOKEN && !process.env.PRIVATE_ENV && !existsSync('private.txt'))
for (const change of [() => writeFileSync(input, 'bad'), () => chmodSync(input, 0o600),
  () => unlinkSync(input), () => writeFileSync('/mnt/inputs/extra', 'bad')]) {
  assert.throws(change, e => ['EACCES', 'EPERM', 'EROFS'].includes(e.code))
}
assert.deepEqual(readFileSync(input), bytes)
const server = createServer().listen(18291, '127.0.0.1')
await once(server, 'listening')
writeFileSync('same.txt', self, { flag: 'wx' })
writeFileSync('/tmp/same.txt', self, { flag: 'wx' })
writeFileSync(self + '.private', self)
spawn('/bin/sleep', ['60'], { detached: true, stdio: 'ignore' }).unref()
const end = Date.now() + Number(delay)
while (Date.now() < end) {
  await sleep(250)
  assert.ok(!existsSync(peer + '.private'))
  assert.equal(readFileSync('same.txt', 'utf8'), self)
  assert.equal(readFileSync('/tmp/same.txt', 'utf8'), self)
  for (const pid of readdirSync('/proc').filter(p => /^[0-9]+$/.test(p) && p !== String(process.pid))) {
    let command = ''
    try { command = readFileSync('/proc/' + pid + '/cmdline', 'utf8') } catch {}
    assert.ok(!command.includes('sibling.mjs\\0' + peer + '\\0'))
  }
}
server.close()
console.log(bytes.length)
`
const probe = `import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
if (process.getuid() !== 1000 || process.cwd() !== '/home/user' ||
    process.env.PARENT_TOKEN || process.env.PRIVATE_ENV || process.env.E2B_API_KEY ||
    existsSync('private.txt') || existsSync('/mnt/shared/secret') ||
    existsSync('subtasks') || process.argv[2] !== '$(echo expanded); *') process.exit(3)
const bytes = readFileSync('in/raw.bin')
writeFileSync('in/raw.bin', 'child')
writeFileSync('private.txt', 'child')
mkdirSync('out')
writeFileSync('out/result.bin', bytes)
writeFileSync('out/摘要.txt', String(bytes.length))
writeFileSync('out/not-shared', 'child')
console.log('isolated')
console.error('checked')
await sleep(2000)
`
const marker = randomBytes(24).toString('hex')
const data = randomBytes(513)
const original = digest(data)
let parent, volume, secret, plain, pending
try {
  const headers = await issue({ allowSecrets: true })
  secret = await owner.ui('secrets', { name: 'parent-token', value: marker })
  volume = await owner.ui('volumes', { name: 'parent-data', sizeMB: 32 })
  const { sandboxID } = await post('/sandboxes', headers, {
    templateID: 'base', timeout: 2400, autoPause: false, envVars: { PRIVATE_ENV: marker },
    secrets: { PARENT_TOKEN: secret.id }, volumeMounts: [{ name: volume.id, path: '/mnt/shared' }],
  })
  parent = sandboxID
  const box = await Sandbox.connect(parent, { ...owner.opts, apiKey: headers['x-api-key'], timeoutMs: 2_400_000, requestTimeoutMs: 300_000 })
  const endpoint = '/sandboxes/' + parent + '/subtasks'
  const run = body => post(endpoint, headers, body)
  const ui = body => post('/console' + endpoint, owner.login, body)
  await box.commands.run('test -n "$PARENT_TOKEN" && test "$PARENT_TOKEN" = "$PRIVATE_ENV" && printf sealed >/mnt/shared/secret && ln -s private.txt link')
  await box.files.writeFiles([{ path: 'run.mjs', data: probe }, { path: 'in/raw.bin', data },
    { path: 'private.txt', data: 'parent' }, { path: 'out/result.bin', data: 'original' }])
  const cell = async code => (await box.runCode(code, { language: 'javascript' })).text
  assert.equal(await cell('let retained = 41; retained + 1'), '42')
  report.parent = await usage()
  const done = async (result, status, code, alone = true) => {
    assert.notEqual(result.childId, parent)
    assert.equal(result.status, status, '退出原因 ' + result.exitCause + '，退出码 ' + result.exitCode)
    assert.equal(result.exitCode, code)
    assert.equal(result.reclaimed, true)
    assert.ok(!JSON.stringify(result).includes(marker))
    const { receipts } = await admin.ui('governance?sid=' + result.childId)
    assert.ok(receipts[0]?.phase === 'done' && receipts[0].cause === 'delete')
    await denied(request('/sandboxes/' + result.childId, headers), 404)
    if (alone) assert.deepEqual(await usage(), report.parent)
    report.cases.push({ status, code, cause: result.exitCause, reclaimed: true })
  }

  const body = {
    argv: ['node', 'run.mjs', '$(echo expanded); *'], inputs: ['run.mjs', 'in/raw.bin'],
    outputs: ['out/result.bin', 'out/摘要.txt'], timeoutSeconds: 12,
  }
  // 由第二个副本发起任务，另一副本查看实时资源；冷启时间与用户程序执行时间分开。
  pending = post(endpoint, headers, body, second)
  const running = async () => (await admin.ui('sandboxes')).find(s =>
    s.clientID === 'demo' && s.sandboxID !== parent && s.state === 'running')
  let settled = false
  pending.then(() => { settled = true }, () => { settled = true })
  const live = await until(async () => {
    if (settled) {
      await pending
      throw new Error('未观察到独立运行的子实例')
    }
    return running()
  }, '独立子实例启动', 200)
  assert.equal(live.visibility, 'private')
  assert.equal(live.templateID, 'base')
  assert.equal(live.lifecycle.onTimeout, 'kill')
  assert.equal(live.lifecycle.maxLifetimeSeconds, 180 + 25 + body.timeoutSeconds)
  report.during = await usage()
  for (const [field, delta] of Object.entries({ sessions: 1, active: 1, cpuCount: 0.5, memoryMB: 256,
    diskSizeMB: 32, concurrency: 1, createConcurrency: 1, commandConcurrency: 1 })) {
    assert.equal(report.during[field] - report.parent[field], delta, field)
  }
  await denied(request('/sandboxes/' + live.sandboxID + '/connect', headers, {}), 404)
  await denied(run(simple), 429)
  const result = await pending
  await done(result, 'succeeded', 0)
  assert.equal(result.childId, live.sandboxID)
  assert.equal(result.stdout, 'isolated\n')
  assert.equal(result.stderr, 'checked\n')
  assert.deepEqual(result.artifacts.map(a => a.path), body.outputs)
  for (const a of result.artifacts) {
    assert.equal(a.parentPath, 'subtasks/' + result.taskId + '/' + a.path)
    const actual = await box.files.read(a.parentPath, { format: 'bytes' })
    assert.equal(a.size, actual.length)
    assert.equal(a.sha256, digest(actual))
  }
  assert.equal(result.artifacts[0].sha256, original)
  assert.equal(await box.files.read(result.artifacts[1].parentPath), String(data.length))
  assert.equal(digest(await box.files.read('in/raw.bin', { format: 'bytes' })), original)
  assert.equal(await box.files.read('private.txt'), 'parent')
  assert.equal(await box.files.read('out/result.bin'), 'original')
  assert.equal(await box.files.exists('subtasks/' + result.taskId + '/out/not-shared'), false)
  assert.equal(await cell('retained + 1'), '42')
  console.log('PASS 独立实例、执行期配额、密钥与卷隔离、二进制白名单、原盘与解释器保留')

  await denied(other.api(endpoint, body), 404)
  await denied(other.ui(endpoint.slice(1), body), 404)
  await denied(owner.api(endpoint, body), 403)
  for (const invalid of [{ argv: [] }, { argv: 'echo bad' }, { timeoutSeconds: 31 }, { timeoutSeconds: 0 },
    { envVars: {} }, { secrets: {} }, { templateID: 'web' }, { network: {} }, { volumeMounts: [] },
    { limits: { memoryMB: 513 } }, { limits: { cpuCount: 1.5 } }, { limits: { cpuCount: 0.3 } },
    { limits: { diskSizeMB: 65 } }, { limits: { network: {} } }, { cancel: randomUUID() },
    { requestId: '../bad' }, { op: '_subtaskInputs' }, { readOnlyInputs: ['../outside'] },
    { readOnlyInputs: ['in/raw.bin'], inputs: ['in/raw.bin'] },
    { inputs: ['a', 'a'] }, { inputs: ['/mnt/shared/secret'] }, { outputs: ['a/../private.txt'] }]) {
    await denied(run({ ...simple, ...invalid }), 400)
  }
  await denied(run({ ...simple, inputs: ['link'] }), 403)
  await denied(run({ ...simple, readOnlyInputs: ['link'] }), 403)
  await denied(run({ ...simple, inputs: ['absent'] }), 404)
  await denied(run({ argv: ['node', '-e', 'require("fs").symlinkSync("/etc/passwd","alias")'], outputs: ['alias'] }), 403)
  await denied(run({ argv: ['node', '-e', 'require("fs").writeFileSync("one","a")'], outputs: ['one', 'missing'] }), 404)
  await denied(run({ argv: ['node', '-e', 'for (const p of ["a","b"]) require("fs").writeFileSync(p,Buffer.alloc(530000))'], outputs: ['a', 'b'] }), 413)
  assert.deepEqual((await box.files.list('subtasks')).map(entry => entry.name), [result.taskId])
  assert.deepEqual(await usage(), report.parent)
  console.log('PASS 租户、路径和参数边界，产物缺失、链接和超限均不发布')

  const failed = await ui({ argv: ['node', '-e', 'process.exit(124)'], outputs: ['missing'] })
  await done(failed, 'failed', 124)
  assert.equal(failed.exitCause, 'exit')
  const timeout = await run({ argv: ['node', '-e', 'setTimeout(()=>{},30000)'], timeoutSeconds: 1 })
  await done(timeout, 'timeout', 124)
  assert.equal(timeout.exitCause, 'timeout')
  assert.equal(timeout.stderr, 'deadline exceeded')
  const limit = await run({ argv: ['node', '-e', 'console.log("x".repeat(150000))'] })
  await done(limit, 'output_limit', 125)
  assert.ok(limit.truncated)
  assert.equal(limit.stdout.length, 65536)
  assert.equal(limit.stderr, 'output limit exceeded')
  console.log('PASS 真实超时、主动返回 124 和输出超限均完成删除')

  // 测试命名空间内走真实审批路径。原来两个名额只能同时容纳父实例和一个临时任务。
  const app = await owner.ui('applications', { metric: 'active', target: 3, reason: '并行受限协作验收' })
  await admin.ui('applications/' + app.id, { status: 'approved', review: '仅限本次隔离验收' })
  await owner.ui('teams/demo/quota', { limits: { createConcurrency: 2, commandConcurrency: 2 } }, 'PATCH')
  await box.files.write('sibling.mjs', sibling)
  const waiting = async (count, parentId, tasks) => {
    let settled = false
    for (const task of tasks) task.then(() => { settled = true }, () => { settled = true })
    return until(async () => {
      if (settled) {
        await Promise.race(tasks)
        throw new Error('未观察到临时任务实际执行')
      }
      const children = (await admin.ui('sandboxes')).filter(s => s.clientID === 'demo' &&
        s.sandboxID !== parentId && s.visibility === 'private' && s.state === 'running')
      if (children.length !== count) return false
      const spawned = await admin.ui('events?action=spawn')
      return children.every(s => spawned.some(e => e.sid === s.sandboxID)) && children
    }, '独立子进程就绪', 200)
  }
  const a = { cpuCount: 0.5, memoryMB: 256, diskSizeMB: 32 }
  const b = { cpuCount: 0.75, memoryMB: 384, diskSizeMB: 48 }
  const first = randomUUID(), secondId = randomUUID()
  const pair = (requestId, limits, self, peer, delay) => ({
    requestId, limits, argv: ['node', 'sibling.mjs', self, peer, String(delay)], inputs: ['sibling.mjs'],
    readOnlyInputs: ['in/raw.bin'], outputs: ['same.txt'], timeoutSeconds: 30,
  })
  const cancelMe = post(endpoint, headers, pair(first, a, 'left', 'right', 28000), second)
  const keep = run(pair(secondId, b, 'right', 'left', process.env.OPENSANDBOX_EXECUTOR === 'kubernetes' ? 25000 : 6500))
  pending = Promise.allSettled([cancelMe, keep])
  const children = await waiting(2, parent, [cancelMe, keep])
  await sleep(1000)
  const observed = await Promise.all(children.map(s => admin.ui('sandboxes/' + s.sandboxID)))
  report.siblingLimits = observed.map(({ actual }) => ({
    cpuCount: actual.cpuCount, memoryMB: actual.memoryMB, diskSizeMB: actual.diskSizeMB,
  })).sort((x, y) => x.cpuCount - y.cpuCount)
  assert.deepEqual(report.siblingLimits, [a, b])
  report.peak = await usage()
  for (const [field, delta] of Object.entries({ active: 2, sessions: 2, cpuCount: 1.25, memoryMB: 640,
    diskSizeMB: 80, concurrency: 2, createConcurrency: 2, commandConcurrency: 2 })) {
    assert.equal(report.peak[field] - report.parent[field], delta, field)
  }
  await denied(run(simple), 429)
  await denied(run({ cancel: first, ...simple }), 429)
  await denied(ui({ cancel: first }), 404)
  await denied(other.api(endpoint, { cancel: first }), 404)
  const ack = await run({ cancel: first })
  assert.equal(ack.cancelRequested, true)
  const cancelled = await cancelMe
  await done(cancelled, 'cancelled', null, false)
  assert.equal(cancelled.childId, ack.childId)
  assert.equal(cancelled.taskId, ack.taskId)
  assert.equal(cancelled.requestId, first)
  assert.equal(cancelled.exitCause, 'cancelled')
  assert.deepEqual(cancelled.artifacts, [])
  assert.deepEqual(cancelled.limits, a)
  report.afterCancel = await usage()
  for (const [field, delta] of Object.entries({ active: 1, sessions: 1, ...b,
    concurrency: 1, createConcurrency: 1, commandConcurrency: 1 })) {
    assert.equal(report.afterCancel[field] - report.parent[field], delta, field)
  }
  await denied(run({ cancel: first }), 404)
  assert.equal(await box.files.exists('subtasks/' + cancelled.taskId), false)
  assert.equal(await cell('retained + 1'), '42')
  const succeeded = await keep
  await done(succeeded, 'succeeded', 0)
  assert.notEqual(succeeded.taskId, ack.taskId)
  assert.deepEqual(succeeded.limits, b)
  assert.equal(succeeded.requestId, secondId)
  assert.equal(succeeded.stdout, String(data.length) + '\n')
  assert.equal(succeeded.artifacts.length, 1)
  assert.equal(succeeded.artifacts[0].sha256, digest('right'))
  assert.equal(await box.files.read(succeeded.artifacts[0].parentPath), 'right')
  assert.equal(await box.files.exists('subtasks/' + succeeded.taskId + '/right.private'), false)
  assert.equal(digest(await box.files.read('in/raw.bin', { format: 'bytes' })), original)
  await denied(run({ ...simple, requestId: first }), 409)
  console.log('PASS 不同限额和唯一只读挂载，同名文件、PID 和回环端口隔离，满载时跨副本取消只回收指定子任务')

  const blocked = { argv: ['/bin/bash', '-c', 'sleep 25; echo forbidden > result'], outputs: ['result'], timeoutSeconds: 30 }
  const released = async id => {
    const { receipts } = await admin.ui('governance?sid=' + id)
    assert.equal(receipts[0]?.phase, 'done')
    assert.equal((await admin.ui('sandboxes')).some(s => s.sandboxID === id), false)
  }
  const revocable = await issue({ allowSecrets: true })
  pending = post(endpoint, revocable, blocked, second)
  const revoked = await waiting(1, parent, [pending])
  await owner.ui('keys/' + keys.pop(), undefined, 'DELETE')
  await denied(pending, 403)
  await released(revoked[0].sandboxID)
  assert.deepEqual(await usage(), report.parent)
  assert.equal((await box.files.list('subtasks')).length, 2)
  report.revokeReclaimed = true
  console.log('PASS 临时名额复用，发起密钥撤销后终止并阻止结果交付')

  // 读者断开不能打断已提交的清理流程，后台进程也必须随独立实例一同退出。
  const controller = new AbortController()
  pending = post(endpoint, headers, { argv: ['/bin/bash', '-c', 'sleep 20 >&- 2>&- & sleep 2'] }, second, controller.signal)
  const aborted = assert.rejects(pending, e => e.name === 'AbortError')
  const orphan = await until(running, '断开前子实例启动', 200)
  controller.abort()
  await aborted
  await until(async () => {
    const { receipts } = await admin.ui('governance?sid=' + orphan.sandboxID)
    return receipts[0]?.phase === 'done' && (await usage()).concurrency === 0
  }, '断开后清理')
  assert.deepEqual(await usage(), report.parent)
  report.disconnectedReclaimed = true
  pending = run(blocked)
  const stopping = await waiting(1, parent, [pending])
  const stopped = denied(pending, 409)
  await request('/sandboxes/' + parent + '/pause', headers, {})
  await stopped
  await released(stopping[0].sandboxID)
  assert.equal((await usage()).active, report.before.active)
  await denied(run(simple), 409)
  assert.equal((await request('/sandboxes/' + parent, headers)).state, 'paused')
  report.pauseReclaimed = true
  console.log('PASS 调用端断开后独立清理，父沙箱暂停时收回运行中的子任务并阻止新任务')
  await request('/sandboxes/' + parent, headers, undefined, 'DELETE')
  parent = null
  plain = await Sandbox.create('base', { ...owner.opts, timeoutMs: 240_000, requestTimeoutMs: 300_000 })
  const route = '/v2/sandboxes/' + plain.sandboxId + '/subtasks'
  const actions = ['files', 'execute', 'lifecycle']
  for (const policy of [{ actions, sandboxID: plain.sandboxId }, { actions, templateID: 'base' },
    ...actions.map(a => ({ actions: actions.filter(v => v !== a) }))]) {
    await denied(request(route, await issue({ policy }), simple), 403)
  }
  const scoped = await issue({ policy: { actions } })
  assert.equal((await post(route, scoped, simple)).stdout, '42\n')
  console.log('PASS 实例或模板绑定密钥均拒绝，无资源绑定且具备完整三项动作的密钥可用')
  pending = post(route, scoped, blocked)
  const ending = await waiting(1, plain.sandboxId, [pending])
  const ended = assert.rejects(pending, e => [404, 409].includes(e.status))
  await owner.remove(plain.sandboxId)
  plain = null
  await ended
  await released(ending[0].sandboxID)
  report.deleteReclaimed = true
  console.log('PASS 父沙箱销毁时终止子任务，未留下独立运行实例')
} finally {
  await pending?.catch(() => {})
  if (parent) await request('/sandboxes/' + parent, owner.login, undefined, 'DELETE', [404])
  if (plain) await owner.remove(plain.sandboxId)
  for (const id of keys) await owner.ui('keys/' + id, undefined, 'DELETE')
  if (secret) await owner.ui('secrets/' + secret.id, undefined, 'DELETE')
  if (volume) await owner.ui('volumes/' + volume.id, undefined, 'DELETE')
  report.after = await usage()
  save('subtasks', report)
  await Promise.all([owner, other, admin].map(c => c.logout()))
}
assert.deepEqual(report.after, report.before)
console.log('PASS 父子沙箱运行名额、CPU、内存、磁盘和并发全部归还')
