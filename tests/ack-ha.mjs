// 仅通过两个已验证的回环转发端点验收。Pod 的替换和清理由外层脚本负责。
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

const {
  OPENSANDBOX_HA_A: a, OPENSANDBOX_HA_B: b, OPENSANDBOX_HA_ID_A: original, OPENSANDBOX_HA_ID_B: survivor,
  OPENSANDBOX_HA_SECRETS: dir, OPENSANDBOX_HA_MARKER: marker, OPENSANDBOX_NAMESPACE: ns
} = process.env
const requestTimeoutMs = 240_000
const proof = { checks: [] }
const start = performance.now()
let stage = '环境与实例校验', verified = false
const elapsed = since => Math.round(performance.now() - since)
function pass(label) {
  proof.checks.push(label)
  console.log('PASS ' + label)
}
const file = name => readFileSync(join(dir, name), 'utf8').trim()
const apiKey = key => ({ 'x-api-key': key })
const auth = session => ({ 'x-opensandbox-session': session })
const sandbox = id => '/sandboxes/' + id

async function ready(url, expected) {
  const r = await fetch(url + '/readyz', { redirect: 'error', signal: AbortSignal.timeout(8000) })
  const data = await r.json()
  assert.ok(r.ok && expected && data.instance === expected)
  assert.ok(data.status === 'ready' && data.workers > 0 && data.postgres === 'up' && data.redis === 'up')
}

// 除显式核验幂等契约和拒绝行为外，单个请求只投递一次。超时不重放有副作用的调用。
async function request(url, path, headers, body, method = body === undefined ? 'GET' : 'POST', allowed = [200, 201, 204]) {
  const res = await fetch(url + path, {
    method, redirect: 'error', signal: AbortSignal.timeout(requestTimeoutMs),
    headers: { 'content-type': 'application/json', ...headers }, body: JSON.stringify(body)
  })
  const text = await res.text()
  if (!allowed.includes(res.status)) throw Object.assign(new Error(), { status: res.status })
  return text ? JSON.parse(text) : null
}

async function login(source, destination, key, admin = false) {
  const { ticket } = admin
    ? await request(source, '/admin/tickets', { 'x-admin-key': key }, { role: 'viewer' })
    : await request(source, '/ops/tickets', apiKey(key), {})
  assert.ok(ticket)
  const header = { 'x-opensandbox-ticket': ticket }
  const { session } = await request(destination, '/ops/login', header, {})
  assert.ok(session)
  await request(source, '/ops/login', header, {}, 'POST', [401])
  return auth(session)
}

const size = ['cpuCount', 'memoryMB', 'diskSizeMB']
const fields = ['sessions', 'active', ...size, 'concurrency']
async function quota(url, session) {
  const data = await request(url, '/console/quota', session)
  const team = data.teams.find(t => t.id === 'demo')
  const usage = row => fields.map(k => {
    assert.ok(Number.isFinite(row[k]))
    return row[k]
  })
  return { account: usage(data.usage), workspace: usage(team.usage), keys: data.usage.keys }
}
async function checkQuota(url, session, base, box, paused = false) {
  // 暂停归还算力而保留工作盘。滚动一分钟的准入量不属于待释放资源。
  const delta = box
    ? [1, paused ? 0 : 1, paused ? 0 : box.cpuCount, paused ? 0 : box.memoryMB, box.diskSizeMB, 0]
    : fields.map(() => 0)
  const deadline = performance.now() + 30_000
  do {
    const now = await quota(url, session)
    if (['account', 'workspace'].every(k => delta.every((v, i) => base[k][i] + v === now[k][i]))
        && (box || now.keys === base.keys)) return
    await sleep(250)
  } while (performance.now() < deadline)
  throw new Error()
}

async function code(box, source, expected) {
  const r = await box.runCode(source, { language: 'javascript', requestTimeoutMs, timeoutMs: requestTimeoutMs })
  assert.ok(!r.error && r.text === String(expected))
}

async function run() {
  assert.match(marker, /^[a-f0-9]{12}$/)
  assert.equal(ns, 'opensandbox_test_' + marker)
  for (const url of [a, b]) {
    assert.match(url, /^http:\/\/127\.0\.0\.1:[1-9][0-9]{0,4}$/)
    assert.equal(new URL(url).origin, url)
  }
  const handoff = join(dir, '.replaced')
  assert.ok(a !== b && original !== survivor && !existsSync(handoff))
  await Promise.all([ready(a, original), ready(b, survivor)])
  verified = true

  const { Sandbox } = await import('@e2b/code-interpreter')
  const key = file('demo.key'), other = file('other.key'), admin = file('admin.key')
  assert.ok(key && other && admin && new Set([key, other, admin]).size === 3)
  const opts = url => ({ apiKey: key, apiUrl: url, sandboxUrl: url, requestTimeoutMs,
    timeoutMs: 900_000, retries: 0, debug: false })
  const master = apiKey(key)
  const idempotent = { ...master, 'idempotency-key': randomUUID() }
  const body = { templateID: 'base', metadata: { ha: marker }, cpuCount: 0.5, memoryMB: 512,
    diskSizeMB: 64, timeout: 900, idleSeconds: 900, autoPause: true, autoResume: { enabled: true } }
  const list = '/v2/sandboxes?metadata=' + encodeURIComponent('ha=' + marker)
  const ids = new Set()
  let session, viewer, issued, sid, baseline, replacement, failure
  const track = row => {
    if (row?.metadata?.ha === marker && /^rl-[a-f0-9]{20}$/.test(row.sandboxID)) ids.add(row.sandboxID)
  }

  async function once(url) {
    const rows = await request(url, list, master)
    rows.forEach(track)
    assert.ok(rows.length === 1 && rows[0].sandboxID === sid && ids.size === 1)
    const receipt = await request(url, '/operations/op-' + sid, master)
    assert.ok(receipt.status === 'succeeded' && receipt.sandboxID === sid && !receipt.envdAccessToken && !receipt.trafficAccessToken)
    const events = await request(url, '/console/events?q=' + sid, session)
    for (const action of ['scheduled', 'create']) {
      assert.equal(events.filter(e => e.sid === sid && e.action === action).length, 1)
    }
  }

  try {
    stage = '票据与工作区'
    session = await login(a, b, key)
    viewer = await login(b, a, admin, true)
    assert.equal((await request(b, '/admin/api/me', viewer)).role, 'viewer')
    await request(a, '/console/quota', viewer, undefined, 'GET', [403])
    baseline = await quota(a, session)
    assert.deepEqual(await quota(b, session), baseline)
    assert.equal((await request(a, list, master)).length, 0)
    pass('双副本独立就绪，跨副本一次性票据、工作区会话和运维权限隔离')

    stage = '并发幂等创建'
    const createStart = performance.now()
    // 首次并发提交，不预先创建。冷启动超过重复请求的等待上限时仅查已有操作。
    const results = await Promise.allSettled([a, b].map(async url => {
      const row = await request(url, '/v2/sandboxes', idempotent, body, 'POST', [201, 409])
      track(row)
      if (!row.sandboxID) assert.equal(row.code, 409)
      return row.sandboxID
    }))
    const error = results.find(r => r.status === 'rejected')
    if (error) throw error.reason
    const rows = await request(b, list, master)
    rows.forEach(track)
    assert.equal(ids.size, 1)
    sid = [...ids][0]
    assert.ok(results.some(r => r.value === sid) && results.every(r => !r.value || r.value === sid))
    const info = await request(a, sandbox(sid), master)
    assert.ok(info.state === 'running' && size.every(k => info[k] === body[k]))
    await once(b)
    await checkQuota(a, session, baseline, info)
    await request(b, sandbox(sid), apiKey(other), undefined, 'GET', [404])
    await request(a, '/operations/op-' + sid, apiKey(other), undefined, 'GET', [404])
    assert.equal((await request(b, list, apiKey(other))).length, 0)
    proof.createMs = elapsed(createStart)
    proof.concurrentCreates = { submitted: 2, accepted: results.filter(r => r.value).length, instances: 1, scheduled: 1, created: 1 }
    pass('同时同键创建仅一条调度与创建记录，账号及工作区仅占一份资源，其他租户不可见')

    stage = '旧客户端与动态密钥'
    const old = await Sandbox.connect(sid, opts(a))
    const peer = await Sandbox.connect(sid, opts(b))
    const path = '/home/user/ha.txt'
    await old.files.write(path, marker)
    await code(old, 'let continuity = 40; continuity', 40)
    const job = await old.commands.run("printf 'created\\n' >> /home/user/ha.log", { timeoutMs: 30_000 })
    assert.equal(job.exitCode, 0)
    issued = await request(a, '/console/keys', session, {
      description: '双副本验收', policy: { sandboxID: sid, actions: ['read', 'files'] }
    })
    assert.ok(issued.secret && /^key-[a-f0-9]{20}$/.test(issued.id))
    pass('官方 SDK 文件、内存和单次写入已建立，临时密钥限定当前实例')

    stage = '副本替换与存活入口'
    const switchStart = performance.now()
    stage = '后端约束'
    const caps=await request(b,'/v2/capabilities',master)
    assert.ok(caps.placement.requirements.backend==='kubernetes' && !caps.placement.requirements.kvm)
    const unsupported=await request(a,'/sandboxes',master,{kvm:true},'POST',[400])
    assert.ok(unsupported.metric==='kvm' && unsupported.reason==='unsupported')
    assert.equal((await old.commands.run('printf retained')).stdout,'retained')
    await checkQuota(b, session, baseline, info)
    pass('声明 Kubernetes 能力，拒绝不支持的 KVM 约束，旧会话和两级配额不变')
    stage = '替换 API'
    console.log('OPENSANDBOX_HA_REPLACE_A')
    // 交接期间只对 B 发送认证流量，不把旧凭据交给尚未核验的新监听者。
    assert.equal(await peer.files.read(path), marker)
    await code(peer, '++continuity', 41)
    const scoped = apiKey(issued.secret)
    const token = await request(b, sandbox(sid) + '/connect', scoped, {})
    assert.ok(token.envdAccessToken)
    const access = { 'e2b-sandbox-id': sid, 'x-access-token': token.envdAccessToken }
    await request(b, '/health', access)
    let reads = 0, outageReads = 0
    do {
      // 将 A 的无凭证探活与 B 的已登录读取配对，单独统计 A 未就绪时成功的业务请求。
      const up = await fetch(a + '/readyz', { redirect: 'error', signal: AbortSignal.timeout(1000) })
        .then(async r => { await r.body?.cancel(); return r.ok }, () => false)
      const view = await request(b, '/console/sandboxes', session)
      assert.equal(view.filter(row => row.sandboxID === sid && row.state === 'running').length, 1)
      reads++
      if (!up) outageReads++
      if (existsSync(handoff)) replacement = file('.replaced')
      if (replacement) break
      await sleep(500)
    } while (elapsed(switchStart) < requestTimeoutMs)
    assert.ok(replacement && replacement !== original && replacement !== survivor)
    await Promise.all([ready(a, replacement), ready(b, survivor)])
    proof.replacementMs = elapsed(switchStart)
    proof.survivingReads = reads
    proof.readsWhileAUnavailable = outageReads
    pass('替换期间 B 继续服务，A 已更换实例，B 身份保持不变')

    stage = '原客户端与旧请求认领'
    assert.equal(await old.files.read(path), marker)
    await code(old, '++continuity', 42)
    assert.equal(await old.files.read('/home/user/ha.log'), 'created\n')
    const replay = await request(a, '/v2/sandboxes', idempotent, body, 'POST', [201])
    track(replay)
    assert.equal(replay.sandboxID, sid)
    await request(b, '/v2/sandboxes', idempotent, { ...body, timeout: 901 }, 'POST', [409])
    await once(a)
    await checkQuota(b, session, baseline, info)
    await request(a, sandbox(sid), session, { metadata: { ha: marker, stage: 'replaced' } }, 'PATCH')
    const observed = await request(b, sandbox(sid), master)
    assert.ok(observed.metadata.stage === 'replaced' && observed.generation === info.generation)
    assert.equal((await request(a, '/admin/api/me', viewer)).role, 'viewer')
    pass('原 SDK 连至新 A，文件与内存连续，同键认领原结果，参数冲突拒绝，元数据跨副本可见')

    stage = '跨副本撤权'
    await request(a, '/health', access)
    await request(a, '/console/keys/' + issued.id, session, { enabled: false }, 'PATCH')
    await request(b, sandbox(sid), scoped, undefined, 'GET', [401])
    await request(b, '/health', access, undefined, 'GET', [404])
    pass('新 A 可验证 B 签发的数据令牌，撤权后 B 拒绝旧密钥与旧令牌')

    stage = '跨副本暂停恢复'
    const pause = performance.now()
    assert.equal(await peer.pause({ mode: 'full', requestTimeoutMs }), true)
    const parked = await request(a, sandbox(sid), master)
    assert.ok(parked.state === 'paused' && parked.pauseMode === 'full' && parked.snapshotBytes > 0)
    await checkQuota(a, session, baseline, info, true)
    proof.pauseMs = elapsed(pause)
    const restore = performance.now()
    const resumed = await Sandbox.connect(sid, opts(a))
    assert.equal(resumed.sandboxId, sid)
    await code(peer, '++continuity', 43)
    assert.equal(await old.files.read(path), marker)
    assert.equal(await resumed.files.read('/home/user/ha.log'), 'created\n')
    assert.equal((await request(b, sandbox(sid), master)).generation, info.generation + 1)
    await checkQuota(b, session, baseline, info)
    proof.restoreMs = elapsed(restore)
    proof.counter = [40, 41, 42, 43]
    pass('B 深暂停归还算力，新 A 恢复原实例，旧 SDK 验证文件、变量和唯一执行结果')
  } catch (error) {
    failure = error
    throw error
  } finally {
    // 若并发响应不完整，用本轮随机元数据找回已创建的资源。只删除能归属于本次测试的对象。
    const cleanup = []
    async function attempt(fn) {
      try { await fn() } catch (e) { cleanup.push(e) }
    }
    await attempt(() => ready(b, survivor))
    if (!cleanup.length) {
      if (baseline) await attempt(async () => {
        const rows = await request(b, '/console/sandboxes', session)
        rows.forEach(track)
      })
      for (const id of ids) await attempt(() => request(b, sandbox(id), master, undefined, 'DELETE', [204, 404]))
      if (/^key-[a-f0-9]{20}$/.test(issued?.id)) {
        await attempt(() => request(b, '/console/keys/' + issued.id, session, undefined, 'DELETE', [204, 404]))
      }
      if (baseline) await attempt(() => checkQuota(b, session, baseline))
      for (const login of [viewer, session]) {
        if (login) await attempt(() => request(b, '/ops/login', login, undefined, 'DELETE'))
      }
    }
    if (cleanup.length) {
      proof.cleanupFailures = cleanup.length
      if (!failure) {
        stage = '资源回收'
        throw cleanup[0]
      }
    }
  }
  stage = '跨副本回收核验'
  await request(a, sandbox(sid), master, undefined, 'GET', [404])
  await request(a, '/console/quota', session, undefined, 'GET', [401])
  proof.released = true
  pass('B 释放沙箱、密钥与会话，新 A 回读已失效，配额恢复基线')
}

try {
  await run()
  proof.ok = true
} catch (e) {
  // 绝不输出异常原文或断言实参，SDK 异常可能携带实例标识、响应内容或完整 URL。
  const status = e.statusCode ?? e.status
  proof.ok = false
  proof.failure = { stage, status: Number.isInteger(status) ? status : undefined,
    line: Number(e.stack?.match(/ack-ha\.mjs:(\d+)/)?.[1]) || undefined }
  console.error('FAIL ' + JSON.stringify(proof.failure))
}
proof.durationMs = elapsed(start)
try {
  if (verified) writeFileSync(join(dir, 'proof.json'), JSON.stringify(proof, null, 2) + '\n', { mode: 0o600, flag: 'wx' })
} catch {
  proof.ok = false
  console.error('FAIL 脱敏回执写入失败')
}
process.exit(proof.ok ? 0 : 1)
