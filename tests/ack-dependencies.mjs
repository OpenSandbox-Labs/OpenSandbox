// 外层负责故障注入与恢复探活。本测试只通过两条已核验身份的回环转发连接业务 API。
import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

const {
  OPENSANDBOX_HA_A: a, OPENSANDBOX_HA_B: b, OPENSANDBOX_HA_ID_A: idA, OPENSANDBOX_HA_ID_B: idB,
  OPENSANDBOX_HA_SECRETS: dir, OPENSANDBOX_HA_MARKER: marker, OPENSANDBOX_NAMESPACE: namespace
} = process.env
const requestTimeoutMs = 240_000
const proof = { checks: [], generations: [], counters: [], sequence: [] }
const start = performance.now()
const elapsed = since => Math.round(performance.now() - since)
let stage = '环境与实例校验', verified = false
const file = name => readFileSync(join(dir, name), 'utf8').trim()
function pass(label) {
  proof.checks.push(label)
  console.log('PASS ' + label)
}

async function ready() {
  await Promise.all([[a, idA], [b, idB]].map(async ([url, expected]) => {
    const res = await fetch(url + '/readyz', { redirect: 'error', signal: AbortSignal.timeout(8000) })
    const data = await res.json()
    assert.ok(res.ok && expected && data.instance === expected && data.status === 'ready')
    assert.ok(data.workers > 0 && data.redis === 'up' && data.postgres === 'up')
  }))
}

const phases = { kill: 'KILL_WORKER', worker: 'REPLACE_WORKER', redis: 'RESTART_REDIS', pg: 'RESTART_PG' }
const flag = phase => join(dir, '.' + phase + '-ready')
async function inject(phase) {
  assert.ok(!existsSync(flag(phase)))
  const since = performance.now()
  console.log('OPENSANDBOX_HA_' + phases[phase])
  while (!existsSync(flag(phase))) {
    assert.ok(elapsed(since) < requestTimeoutMs)
    await sleep(150)
  }
  // 外层恢复标志不可代替实例身份核验。故障期间两端不能悄悄切到其他 API。
  await ready()
  proof[phase + 'Ms'] = elapsed(since)
}

// 只轮询外层交接标志和后台文件进度。命令、创建、登录和票据兑换均不做失败重放。
async function request(url, path, headers, body, method = body === undefined ? 'GET' : 'POST', allowed = [200, 201, 204]) {
  const r = await fetch(url + path, {
    method, redirect: 'error', signal: AbortSignal.timeout(requestTimeoutMs),
    headers: { 'content-type': 'application/json', ...headers }, body: JSON.stringify(body)
  })
  const raw = await r.text()
  if (!allowed.includes(r.status)) throw Object.assign(new Error(), { status: r.status })
  return raw ? JSON.parse(raw) : null
}

async function ticket(url, key) {
  const since = performance.now()
  const row = await request(url, '/ops/tickets', key, {})
  assert.ok(row.ticket && row.expiresIn === 60)
  return { header: { 'x-opensandbox-ticket': row.ticket }, since, ttlMs: row.expiresIn * 1000 }
}
async function login(source, destination, key) {
  const { header } = await ticket(source, key)
  const { session } = await request(destination, '/ops/login', header, {})
  assert.ok(session)
  await request(source, '/ops/login', header, {}, 'POST', [401])
  return { 'x-opensandbox-session': session }
}

async function quota(session) {
  const data = await request(a, '/console/quota', session)
  const team = data.teams.find(t => t.id === 'demo')
  return [data.usage, team.usage].map(row =>
    ['sessions', 'active', 'cpuCount', 'memoryMB', 'diskSizeMB'].map(k => {
      assert.ok(Number.isFinite(row[k]))
      return row[k]
    }))
}

async function run() {
  assert.match(marker, /^[a-f0-9]{12}$/)
  assert.equal(namespace, 'opensandbox_test_' + marker)
  for (const url of [a, b]) {
    assert.match(url, /^http:\/\/127\.0\.0\.1:[1-9][0-9]{0,4}$/)
    assert.equal(new URL(url).origin, url)
  }
  assert.ok(a !== b && idA !== idB && Object.keys(phases).every(k => !existsSync(flag(k))))
  await ready()
  verified = true
  const { Sandbox } = await import('@e2b/code-interpreter')
  const key = file('demo.key'), other = file('other.key')
  assert.ok(key && other && key !== other)
  const owner = { 'x-api-key': key }
  const outsider = { 'x-api-key': other }
  const list = '/v2/sandboxes?metadata=' + encodeURIComponent('recovery=' + marker)
  const path = '/home/user/dependency-state', log = '/home/user/dependency-log'
  const ids = new Set()
  let box, sid, api, pid, generation, session, baseline, failure
  function track(row) {
    if (row?.metadata?.recovery === marker && /^rl-[a-f0-9]{20}$/.test(row.sandboxID)) ids.add(row.sandboxID)
  }
  async function access() {
    const info = await request(b, api + '/connect', session, {})
    assert.ok(info.envdAccessToken)
    const headers = { 'e2b-sandbox-id': sid, 'x-access-token': info.envdAccessToken }
    await request(a, '/health', headers)
    return headers
  }

  async function check() {
    // 深暂停后第一条指令必须由原 SDK 自动唤醒，禁止重新连接掩盖令牌或内存丢失。
    const first = proof.counters.length === 0
    const r = await box.runCode(first ? 'let dependencyCounter = 70; dependencyCounter' : '++dependencyCounter',
      { language: 'javascript', requestTimeoutMs, timeoutMs: requestTimeoutMs })
    assert.ok(!r.error && r.text === String(70 + proof.counters.length))
    proof.counters.push(Number(r.text))
    assert.equal(await box.files.read(path), marker)
    const processes = await box.commands.list()
    assert.equal(processes.filter(p => p.pid === pid).length, 1)
    // 原进程只追加一次 started。每条后续记录都从进程内存递增，重跑或回退都会破坏序列。
    const prev = proof.sequence.at(-1) ?? 0
    const since = performance.now()
    for (;;) {
      assert.ok(elapsed(since) < 30_000)
      if (!first || await box.files.exists(log)) {
        const lines = (await box.files.read(log)).trimEnd().split('\n')
        assert.ok(lines[0] === 'started' && lines.slice(1).every((line, i) => line === String(i + 1)))
        if (lines.length - 1 > prev) {
          proof.sequence.push(lines.length - 1)
          break
        }
      }
      await sleep(200)
    }
    const rows = await request(a, list, owner)
    rows.forEach(track)
    assert.ok(ids.size === 1 && rows.length === 1 && rows[0].sandboxID === sid)
    const info = await request(b, api, owner)
    assert.ok(info.sandboxID === sid && info.metadata.recovery === marker && info.state === 'running')
    assert.equal(info.generation, generation)
    proof.generations.push(info.generation)
    const view = await request(a, '/console/sandboxes', session)
    assert.equal(view.filter(row => row.sandboxID === sid && row.state === 'running').length, 1)
    await request(b, api, outsider, undefined, 'GET', [404])
    assert.equal((await request(a, list, outsider)).length, 0)
    const events = await request(b, '/console/events?q=' + sid, session)
    for (const action of ['scheduled', 'create']) {
      assert.equal(events.filter(e => e.sid === sid && e.action === action).length, 1)
    }
    const delta = [1, 1, info.cpuCount, info.memoryMB, info.diskSizeMB]
    assert.deepEqual(await quota(session), baseline.map(row => row.map((v, i) => v + delta[i])))
  }

  try {
    stage = '建立原会话'
    session = await login(a, b, owner)
    baseline = await quota(session)
    assert.equal((await request(b, list, owner)).length, 0)
    const row = await request(a, '/v2/sandboxes', owner, { templateID: 'base', metadata: { recovery: marker },
      cpuCount: 0.5, memoryMB: 512, diskSizeMB: 64, timeout: 3600, idleSeconds: 3600,
      autoPause: true, autoResume: { enabled: true } })
    track(row)
    assert.ok(ids.size === 1 && Number.isSafeInteger(row.generation))
    sid = row.sandboxID
    api = '/sandboxes/' + sid
    generation = row.generation
    box = await Sandbox.connect(sid, { apiKey: key, apiUrl: a, sandboxUrl: a, debug: false,
      timeoutMs: 3_600_000, requestTimeoutMs, retries: 0 })
    await box.files.write(path, marker)
    const writer = await box.commands.run(String.raw`node -e 'const fs=require("fs"), log="/home/user/dependency-log"
fs.appendFileSync(log,"started\n")
let n=0; setInterval(()=>fs.appendFileSync(log, (++n)+"\n"),200)'`, { background: true, timeoutMs: 0 })
    pid = writer.pid
    await writer.disconnect()
    await check()
    const pending = await ticket(a, owner)
    const oldAccess = await access()
    pass('官方 SDK 已保存文件、内存变量和单个后台写者，租户隔离及两级配额正常')

    stage = 'Worker 进程被终止'
    await inject('kill')
    const live = await request(a, api, owner)
    assert.ok(live.state === 'running' && live.generation === generation)
    await check()
    pass('Worker 非正常退出后接管原代，后台进程继续写入，调度与创建事件均只有一次')

    stage = 'Worker Pod 优雅替换'
    await inject('worker')
    const parked = await request(b, api, owner)
    assert.ok(parked.state === 'paused' && parked.pauseMode === 'full' && parked.snapshotBytes > 0)
    assert.equal(parked.generation, generation)
    generation++
    await check()
    await request(b, '/health', oldAccess)
    pass('优雅退出保存完整检查点，原 SDK 自动唤醒到下一代，原进程和内存连续')

    stage = 'Redis 清空后重新授权'
    // 初始票据可能在两个 Worker 场景中自然过期，补签一张并确保拒绝发生在有效期内。
    const fresh = await ticket(b, owner)
    await inject('redis')
    await request(a, '/ops/login', fresh.header, {}, 'POST', [401])
    proof.ticketAgeMs = elapsed(fresh.since)
    assert.ok(proof.ticketAgeMs < fresh.ttlMs)
    await request(b, '/ops/login', pending.header, {}, 'POST', [401])
    await request(a, '/console/quota', session, undefined, 'GET', [401])
    await request(b, '/health', oldAccess, undefined, 'GET', [404])
    session = await login(b, a, owner)
    const newAccess = await access()
    await check()
    pass('Redis 清空后未到期票据、旧登录和派生令牌失效，重新授权后原 SDK 可用')

    stage = 'PostgreSQL 重启与 Worker 重新取得租约'
    await inject('pg')
    await request(b, '/health', newAccess)
    await check()
    assert.equal(await box.commands.kill(pid), true)
    pass('数据库重启后原登录、原 SDK 和当前代仍可用，序号无缺漏或重复，写者可终止')
  } catch (e) {
    failure = e
    throw e
  } finally {
    // 故障未恢复时不把凭据发送给未知实例。用长期密钥回收，避免依赖已清空的登录会话。
    try {
      await ready()
      if (baseline) {
        const rows = await request(b, list, owner)
        rows.forEach(track)
        for (const id of ids) await request(b, '/sandboxes/' + id, owner, undefined, 'DELETE', [204, 404])
        assert.equal((await request(a, list, owner)).length, 0)
        if (!failure) assert.deepEqual(await quota(session), baseline)
      }
      if (session) await request(b, '/ops/login', session, undefined, 'DELETE')
      proof.released = true
    } catch (e) {
      proof.released = false
      if (!failure) {
        stage = '回收沙箱和会话'
        throw e
      }
    }
  }
  pass('沙箱和会话已回收，账号及工作区配额恢复')
}

try {
  await run()
  proof.ok = true
} catch (e) {
  // 避免将 SDK 错误原文、内部地址、标识、凭据及断言实参写到日志。
  proof.ok = false
  const status = e.statusCode ?? e.status
  proof.failure = { stage, status: Number.isInteger(status) ? status : undefined,
    line: Number(e.stack?.match(/ack-dependencies\.mjs:(\d+)/)?.[1]) || undefined }
  console.error('FAIL ' + JSON.stringify(proof.failure))
}
proof.durationMs = elapsed(start)
try {
  if (verified) writeFileSync(join(dir, 'dependencies.json'), JSON.stringify(proof, null, 2) + '\n', { mode: 0o600, flag: 'wx' })
} catch {
  proof.ok = false
  console.error('FAIL 脱敏回执写入失败')
}
process.exit(proof.ok ? 0 : 1)
