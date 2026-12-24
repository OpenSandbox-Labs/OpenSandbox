// J02。SDK 与 CLI 各从空目录接入，操作回执和断线恢复只计入 OpenSandbox 原生接口。
import { execFileSync } from 'node:child_process'
import { randomInt, randomUUID } from 'node:crypto'
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, save, testReplica, until } from './runtime.mjs'

const report = { sdk: {}, cli: {}, native: {}, checks: [] }
const elapsed = start => Math.round(performance.now() - start)
let stage = '核对测试空间和副本'
function pass(label) {
  report.checks.push(label)
  console.log('PASS ' + label)
}

// 整个函数作为独立 Node 客户端执行。子进程没有服务端路径、配置、集群凭据和父进程的登录态。
async function customer(mode) {
  const { default: assert } = await import('node:assert/strict')
  const { readFileSync, writeFileSync } = await import('node:fs')
  const { spawnSync } = await import('node:child_process')
  const { E2B_API_KEY: apiKey, OPENSANDBOX_URL: url } = process.env
  assert.notEqual(process.getuid(), 0)
  const result = { amounts: [], exitCodes: [] }
  const sdk = mode === 'sdk' ? await import('@e2b/code-interpreter') : null
  const start = performance.now()
  function cli(args, expected = 0) {
    const r = spawnSync('opensandboxctl', args, { encoding: 'utf8', timeout: 245_000 })
    const log = r.stdout + r.stderr
    assert.ok(!log.includes(apiKey) && !/envdAccessToken|trafficAccessToken/.test(log))
    assert.equal(r.status, expected)
    const row = JSON.parse(r.stdout || r.stderr)
    assert.ok(row.requestID)
    return row.data
  }
  if (sdk) {
    result.install = 'npm ci --offline'
    const lock = JSON.parse(readFileSync('package-lock.json')).packages
    for (const name of ['@e2b/code-interpreter', 'e2b']) {
      const path = 'node_modules/' + name
      const { version } = JSON.parse(readFileSync(path + '/package.json'))
      assert.equal(version, lock[path].version)
      result[name] = version
    }
  } else {
    const version = spawnSync('opensandboxctl', ['--version'], { encoding: 'utf8' })
    assert.equal(version.status, 0)
    assert.match(version.stdout.trim(), /^opensandboxctl \d+\.\d+\.\d+$/)
    result.version = version.stdout.trim()
  }
  const box = sdk && await sdk.Sandbox.create('code-interpreter-v1', {
    apiKey, apiUrl: url, sandboxUrl: url, timeoutMs: 600_000, requestTimeoutMs: 240_000, retries: 0
  })
  const sid = sdk ? box.sandboxId : cli(['create', '--lease-secs', '600']).sandboxID
  result.createMs = Math.round(performance.now() - start)
  const remote = name => '/home/user/' + name
  const upload = name => sdk ? box.files.write(remote(name), readFileSync(name))
    : cli(['upload', sid, name, remote(name)])
  const command = 'node total.js > result.txt && cat result.txt && test "$(cat result.txt)" = 42'
  async function check(expected, exit) {
    const r = sdk ? await box.commands.run(command).catch(e => {
      if (!(e instanceof sdk.CommandExitError)) throw e
      return e
    }) : cli(['exec', sid, '--', '/bin/sh', '-c', command], exit)
    assert.equal(r.exitCode, exit)
    assert.equal(r.stdout, expected + '\n')
    result.amounts.push(Number(r.stdout))
    result.exitCodes.push(r.exitCode)
  }
  try {
    const source = "const rows=require('./orders.json')\nconsole.log(rows.reduce((sum,x)=>sum+Math.abs(x),0))\n"
    writeFileSync('orders.json', JSON.stringify([31, 14, -3]))
    writeFileSync('total.js', source)
    await upload('orders.json')
    await upload('total.js')
    await check(48, 1)
    // 只改汇总公式，不替换订单输入、断言或沙箱。
    const fixed = source.replace('Math.abs(x)', 'x')
    assert.equal(source.split('\n').filter((line, i) => line !== fixed.split('\n')[i]).length, 1)
    writeFileSync('total.js', fixed)
    await upload('total.js')
    await check(42, 0)
    if (sdk) writeFileSync('downloaded.txt', await box.files.read(remote('result.txt'), { format: 'bytes' }))
    else cli(['download', sid, remote('result.txt'), 'downloaded.txt'])
    const bytes = readFileSync('downloaded.txt')
    assert.deepEqual(bytes, Buffer.from('42\n'))
    result.artifactBytes = bytes.length
  } finally {
    if (sdk) assert.equal(await box.kill(), true)
    else cli(['kill', sid])
  }
  console.log(JSON.stringify(result))
}

function firstUse(mode, key, url) {
  const uid = randomInt(500000, 200000000)
  const tmp = mkdtempSync('/tmp/opensandbox-first-use-')
  const cwd = join(tmp, 'work')
  const env = { PATH: tmp + ':/usr/bin:/bin', HOME: cwd, LANG: 'C.UTF-8' }
  try {
    chmodSync(tmp, 0o711)
    mkdirSync(cwd, { mode: 0o700 })
    assert.deepEqual(readdirSync(cwd), [])
    for (const [src, name] of [[process.execPath, 'node'], ['client/target/debug/opensandboxctl', 'opensandboxctl']]) {
      copyFileSync(src, join(tmp, name))
      chmodSync(join(tmp, name), 0o755)
    }
    if (mode === 'sdk') {
      // 沿用 deploy/client.sh 的 npm 缓存和锁文件。安装阶段不注入 API Key，禁止外部下载及安装脚本。
      for (const name of ['package.json', 'package-lock.json']) copyFileSync('tests/' + name, join(cwd, name))
      execFileSync('npm', ['ci', '--offline', '--ignore-scripts', '--no-audit', '--no-fund',
        '--cache', resolve('.cache/npm')], { cwd, env: { ...env, PATH: process.env.PATH }, stdio: 'pipe', timeout: 60_000 })
    }
    execFileSync('chown', ['-R', '-h', uid + ':' + uid, cwd])
    const args = ['--reuid=' + uid, '--regid=' + uid, '--clear-groups', '--no-new-privs',
      'node', '--input-type=module', '-e', 'await (' + customer.toString() + ')("' + mode + '")']
    const out = execFileSync('/usr/bin/setpriv', args, { cwd, encoding: 'utf8', stdio: 'pipe', timeout: 600_000,
      env: { ...env, E2B_API_KEY: key, OPENSANDBOX_URL: url, OPENSANDBOX_HTTP_TIMEOUT_SECS: '240' } })
    assert.ok(!out.includes(key))
    return JSON.parse(out)
  } finally {
    rmSync(tmp, { recursive: true, force: true })
  }
}

async function run() {
  assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
  assert.equal(root, 'http://127.0.0.1:' + process.env.OPENSANDBOX_PORT)
  const second = await testReplica()
  assert.notEqual(root, second)
  const u = await client(), other = await client('other')
  const seen = new Map()
  let template, credential
  const collection = '/v2/sandboxes'
  const fields = ['sessions', 'active', 'cpuCount', 'memoryMB', 'diskSizeMB', 'concurrency']
  async function usage(who) {
    const data = await who.ui('quota')
    const team = data.teams.find(t => t.id === (who === u ? 'demo' : 'other'))
    return [data.usage, team.usage].map(row => fields.map(k => {
      assert.ok(Number.isFinite(row[k]))
      return row[k]
    }))
  }
  async function release(sid) {
    await seen.get(sid).remove(sid)
    seen.delete(sid)
  }
  async function call(who, url, path, status, { body, key, asyncCreate, signal, method = body ? 'POST' : 'GET' } = {}) {
    const headers = { 'content-type': 'application/json', 'x-api-key': who.opts.apiKey }
    if (key) headers['idempotency-key'] = key
    if (asyncCreate) headers.prefer = 'respond-async'
    const timeout = AbortSignal.timeout(240_000)
    const res = await fetch(url + path, { method, headers, body: JSON.stringify(body), redirect: 'error',
      signal: signal ? AbortSignal.any([signal, timeout]) : timeout })
    const raw = await res.text()
    const data = raw ? JSON.parse(raw) : null
    // 两条创建路由中任一先持久化都可能成为唯一成功响应，另一条等待到期只有冲突回包。
    if (res.ok && data?.sandboxID && [collection, '/sandboxes'].includes(path)) seen.set(data.sandboxID, who)
    if (![status].flat().includes(res.status)) throw Object.assign(new Error(), { status: res.status })
    assert.ok(res.headers.get('x-request-id'))
    if (path.startsWith('/operations/') || asyncCreate) {
      assert.ok(!data.envdAccessToken && !data.trafficAccessToken)
    }
    if (asyncCreate && res.status === 202) {
      assert.equal(res.headers.get('location'), '/operations/' + data.operationID)
      assert.equal(res.headers.get('retry-after'), '1')
      assert.equal(data.status, 'pending')
    }
    return data
  }
  const operation = sid => '/operations/op-' + sid
  const waitFor = (url, sid, status) => until(async () => {
    const row = await call(u, url, operation(sid), 200)
    assert.equal(row.sandboxID, sid)
    if (row.status === status) return row
    assert.ok(['pending', 'cancelling'].includes(row.status))
  }, status, 240)
  async function unique(sid) {
    const log = await u.ui('events?q=' + sid)
    for (const action of ['scheduled', 'create']) {
      assert.equal(log.filter(e => e.sid === sid && e.action === action).length, 1)
    }
  }
  async function baseline(who, initial) {
    await until(async () => {
      const now = await usage(who)
      return now.every((row, i) => row.every((v, j) => v === initial[i][j]))
    }, '归还配额', 30)
  }
  try {
    const before = await usage(u), beforeOther = await usage(other)
    assert.equal(before[0][0], 0)
    assert.equal(beforeOther[0][0], 0)
    credential = await u.ui('keys', { description: '首次接入' })
    assert.ok(credential.secret)
    for (const mode of ['sdk', 'cli']) {
      stage = mode === 'sdk' ? '空目录官方 SDK' : '空目录 Rust CLI'
      report[mode] = firstUse(mode, credential.secret, mode === 'sdk' ? root : second)
      await baseline(u, before)
      pass(stage + ' 上传、复现 48、修正一行、重跑 42、下载并回收')
    }
    stage = '跨副本幂等和工作区边界'
    const caps = await u.api('/v2/capabilities')
    assert.equal(caps.sandbox.create.cancel, 'pending')
    const key = randomUUID(), metadata = { task: 'reconcile', run: key }
    const body = { templateID: 'base', metadata, timeout: 600 }
    // 两个真实 API 同时首次提交，字段顺序不同。冷启动超过重复请求的 30 秒等待上限时按操作查询。
    const concurrentStart = performance.now()
    const pair = await Promise.allSettled([
      call(u, root, collection, [201, 409], { body, key }),
      call(u, second, '/sandboxes', [201, 409], { key, body: { timeout: 600,
        metadata: { run: key, task: 'reconcile' }, templateID: 'base' } })
    ])
    const error = pair.find(r => r.status === 'rejected')
    if (error) throw error.reason
    const replies = pair.map(r => r.value)
    const delivered = replies.find(v => v.sandboxID)
    const sid = delivered?.sandboxID
    assert.ok(sid && replies.every(r => r.sandboxID === sid ||
      (r.code === 409 && r.reason === 'conflict' && elapsed(concurrentStart) >= 30_000)))
    await waitFor(second, sid, 'succeeded')
    await unique(sid)
    const delta = [1, 1, delivered.cpuCount, delivered.memoryMB, delivered.diskSizeMB, 0]
    assert.deepEqual(await usage(u), before.map(row => row.map((v, i) => v + delta[i])))
    const conflict = await call(u, second, collection, 409, { key, body: { ...body, timeout: 300 } })
    assert.equal(conflict.reason, 'conflict')
    const independent = await call(other, second, collection, 201, { body, key })
    assert.notEqual(independent.sandboxID, sid)
    await call(other, second, operation(sid), 404)
    await call(u, root, '/sandboxes/' + independent.sandboxID, 404)
    await call(u, second, operation(sid), 409, { method: 'DELETE' })
    report.native.concurrent = { requests: 2, delivered: 1, conflictsWhileStarting: replies.filter(v => !v.sandboxID).length,
      differentBody: 409, independentWorkspaces: 2 }
    await release(independent.sandboxID)
    await release(sid)
    await baseline(other, beforeOther)
    await baseline(u, before)
    pass('等价请求只交付一次并占一份配额，换内容冲突，换工作区同键独立')

    template = await u.ui('templates', { name: 'first-use-' + randomUUID().slice(0, 8), base: 'base',
      startCommand: 'sleep 2; echo initialized >> starts', readyCommand: 'test -s starts' })
    assert.equal(template.status, 'ready')
    const slow = { templateID: template.id, timeout: 600 }
    async function firstCommand(id, since, acceptedMs) {
      await waitFor(second, id, 'succeeded')
      const readyMs = elapsed(since)
      const box = await Sandbox.connect(id, { ...u.opts, apiUrl: second, sandboxUrl: second,
        retries: 0, requestTimeoutMs: 240_000 })
      const r = await box.commands.run('cat starts')
      const firstCommandMs = elapsed(since)
      assert.ok(r.exitCode === 0 && r.stdout === 'initialized\n')
      await unique(id)
      await release(id)
      return { acceptedMs, readyMs, firstCommandMs, initializations: 1 }
    }
    stage = '异步受理和实际就绪'
    const start = performance.now()
    const accepted = await call(u, root, collection, 202, { key: randomUUID(), body: slow, asyncCreate: true })
    const acceptedMs = elapsed(start)
    assert.equal(accepted.operationID, 'op-' + accepted.sandboxID)
    report.native.asyncCreate = await firstCommand(accepted.sandboxID, start, acceptedMs)
    pass('异步 202 只表示受理，另一 API 可查操作，真实首命令读到一次初始化')

    stage = '原调用断线后跨副本重查'
    const since = performance.now(), control = new AbortController()
    const pending = call(u, root, collection, 201, { body: slow, key: randomUUID(), signal: control.signal })
      .then(() => false, e => e.name === 'AbortError')
    // 先核实服务已持久化受理，再主动断开同步连接。另一副本只查原操作，不补发创建。
    const allocated = await until(async () => (await u.ui('sandboxes'))
      .find(v => v.templateID === template.id && v.state === 'starting'), '等待已受理', 240)
    seen.set(allocated.sandboxID, u)
    control.abort()
    assert.equal(await pending, true)
    report.native.disconnect = await firstCommand(allocated.sandboxID, since, elapsed(since))
    pass('同步响应返回前断线，另一 API 查回原操作，首次命令确认初始化未重放')

    stage = '撤销待交付操作'
    const cancel = await call(u, root, collection, 202, { key: randomUUID(), body: slow, asyncCreate: true })
    const loc = operation(cancel.sandboxID)
    await call(other, second, loc, 404, { method: 'DELETE' })
    assert.equal((await call(u, second, loc, 202, { method: 'DELETE' })).status, 'cancelling')
    await waitFor(root, cancel.sandboxID, 'cancelled')
    await call(u, second, '/sandboxes/' + cancel.sandboxID, 404)
    seen.delete(cancel.sandboxID)
    assert.equal((await u.ui('sandboxes')).length, 0)
    await baseline(u, before)
    report.native.cancel = { status: 'cancelled', remaining: 0, quotaRestored: true }
    pass('待交付操作由另一 API 取消，跨工作区取消被拒绝，实例清空并归还配额')
  } finally {
    for (const [sid, who] of seen) await who.remove(sid)
    if (template) await u.ui('templates/' + template.id, undefined, 'DELETE')
    if (credential) await u.ui('keys/' + credential.id, undefined, 'DELETE')
    await Promise.all([u.logout(), other.logout()])
  }
}

try {
  await run()
  report.ok = true
} catch (e) {
  // SDK 与 CLI 错误可能附完整请求或访问令牌，只记录步骤、状态和本文件位置。
  report.ok = false
  report.failure = { stage, status: Number.isInteger(e.status) ? e.status : undefined,
    line: Number(e.stack?.match(/ack-first-use\.mjs:(\d+)/)?.[1]) || undefined }
  console.error('FAIL ' + JSON.stringify(report.failure))
  process.exitCode = 1
}
save('ack-first-use', report)
