// 不带 --run 仅校验统计与判定逻辑。延迟加载 runtime.mjs，避免模拟时接触状态目录、SDK 和集群。
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { setTimeout as sleep } from 'node:timers/promises'
import { promisify } from 'node:util'

const env = process.env
const args = process.argv.slice(2)
assert.ok(!args.length || (args.length === 1 && args[0] === '--run'), '用法：node tests/ack-scale.mjs [--run]')
function number(name, fallback, min, max) {
  const n = Number(env['OPENSANDBOX_ACK_SCALE_' + name] ?? fallback)
  assert.ok(Number.isSafeInteger(n) && n >= min && n <= max, name + ' 范围 ' + min + '–' + max)
  return n
}
const parallel = number('CONCURRENCY', 2, 1, 16)
const config = {
  rounds: number('ROUNDS', 1, 1, 12), parallel, tenants: number('TENANTS', Math.min(2, parallel), 1, Math.min(2, parallel)),
  timeoutSec: number('TIMEOUT_SEC', 420, 60, 900), observeSec: number('OBSERVE_SEC', 0, 0, 1800),
  requestedCPU: number('CPU', 0, 0, 2),
  require429: number('REQUIRE_429', 0, 0, 1) === 1, template: 'base',
}
const roles = ['demo', 'other'].slice(0, config.tenants)
const shapeKeys = ['cpuCount', 'memoryMB', 'diskSizeMB']
const quotaKeys = ['sessions', 'active', ...shapeKeys, 'concurrency']
const pick = (obj, keys) => Object.fromEntries(keys.map(k => [k, obj[k]]))
const elapsed = start => Math.round(performance.now() - start)
const report = { timeUTC: new Date().toISOString(), config, rounds: [], pool: [], errors: [] }
const begin = performance.now()

// 深停保留工作盘与会话，只有删除才归还。每分钟新增核数是滚动窗口，不能当作未回收资源。
function expected(base, rows, phase) {
  const q = { ...base }
  for (const row of rows) {
    if (phase === 'released') continue
    q.sessions++
    q.diskSizeMB += row.shape.diskSizeMB
    if (phase === 'paused') continue
    q.active++
    q.cpuCount += row.shape.cpuCount
    q.memoryMB += row.shape.memoryMB
  }
  return q
}
function distribution(values) {
  const sorted = values.filter(Number.isFinite).sort((a, b) => a - b)
  const n = sorted.length
  return n ? { n, p50: sorted[Math.ceil(n * .5) - 1], p95: sorted[Math.ceil(n * .95) - 1], max: sorted.at(-1) } : { n }
}
function summarize(rows) {
  const accepted = rows.filter(r => r.create === 'accepted')
  const rejected = rows.filter(r => r.create === 'rejected429')
  const verified = accepted.filter(r => r.continuity && r.released)
  const moved = verified.filter(r => r.running.nodeUID !== r.restored.nodeUID)
  const stages = ['firstCommandMs', 'coldToOutputMs', 'pauseMs', 'pauseToZeroMs', 'wakeMs', 'connectMs', 'releaseMs']
  const resources = phase => Object.fromEntries(['cpuUsedPct', 'memUsed', 'diskUsed'].map(k =>
    [k, distribution(verified.map(r => r[phase].metrics[k]))]))
  return {
    attempts: rows.length, accepted: accepted.length, rejected429: rejected.length,
    createFailures: rows.length - accepted.length - rejected.length, verified: verified.length,
    crossNode: { observed: moved.length, compared: verified.length, status: moved.length ? 'observed' : 'not_observed' },
    running: resources('running'), restored: resources('restored'),
    createMs: distribution(accepted.map(r => r.createMs)), rejectionMs: distribution(rejected.map(r => r.createMs)),
    ...Object.fromEntries(stages.map(k => [k, distribution(verified.map(r => r[k]))])),
  }
}
function elasticity(samples, rows) {
  const initial = new Set(samples[0].uids)
  const added = new Set(samples.flatMap(s => s.uids).filter(uid => !initial.has(uid)))
  const hosted = new Set(rows.flatMap(r => [r.running?.nodeUID, r.restored?.nodeUID]).filter(uid => added.has(uid)))
  const last = samples.at(-1).uids
  return { initial: initial.size, peak: Math.max(...samples.map(s => s.total)), final: last.length,
    added: added.size, hosted: hosted.size, hostedThenRemoved: [...hosted].filter(uid => !last.includes(uid)).length }
}

const shell = promisify(execFile)
async function readList(path) {
  // 只读固定资源路径。kubectl 的错误和原始对象可能包含内部地址或凭据，禁止原样输出。
  const { stdout } = await shell(env.OPENSANDBOX_KUBECTL || 'kubectl', ['--request-timeout=10s', 'get', '--raw', path],
    { timeout: 15000, maxBuffer: 16 * 1024 * 1024 })
  const { items } = JSON.parse(stdout)
  assert.ok(Array.isArray(items))
  return items
}
const ready = obj => obj.status.conditions?.some(c => c.type === 'Ready' && c.status === 'True')
async function pool(round, phase) {
  const key = 'alibabacloud.com/nodepool-id'
  const selector = key + '=' + env.OPENSANDBOX_K8S_NODEPOOL
  const nodes = await readList('/api/v1/nodes?labelSelector=' + encodeURIComponent(selector))
  assert.ok(nodes.every(n => n.metadata.labels[key] === env.OPENSANDBOX_K8S_NODEPOOL && n.metadata.uid))
  // 仅保留运行批次中使用的节点创建时间，不保留名称、地域内地址和供应商 ID。
  for (const node of nodes) {
    report.nodeCreated ??= {}
    report.nodeCreated[node.metadata.uid] = node.metadata.creationTimestamp
  }
  const byName = new Map(nodes.map(n => [n.metadata.name, n.metadata.uid]))
  report.pool.push({ round, phase, atMs: elapsed(begin), total: nodes.length, ready: nodes.filter(ready).length,
    schedulable: nodes.filter(n => ready(n) && !n.spec.unschedulable).length, uids: [...byName.values()].sort() })
  return byName
}
async function waitFor(check, seconds, label) {
  const start = performance.now()
  do {
    const result = await check()
    if (result) return result
    await sleep(1000)
  } while (elapsed(start) < seconds * 1000)
  throw Object.assign(new Error(label), { name: 'TimeoutError', check: label, seconds })
}
async function pod(sid, active) {
  assert.match(sid, /^rl-[a-f0-9]{20}$/)
  const selector = 'app.kubernetes.io/name=opensandbox-sandbox,opensandbox.io/session=' + sid
  const path = '/api/v1/namespaces/' + env.OPENSANDBOX_K8S_NAMESPACE + '/pods?labelSelector=' + encodeURIComponent(selector)
  return waitFor(async () => {
    const pods = await readList(path)
    for (const p of pods) {
      assert.equal(p.metadata.namespace, env.OPENSANDBOX_K8S_NAMESPACE)
      assert.equal(p.metadata.labels['opensandbox.io/session'], sid)
      assert.equal(p.metadata.labels['app.kubernetes.io/name'], 'opensandbox-sandbox')
    }
    // 终止中的 Pod 也要消失。单看 phase 或 Ready 为假无法证明资源已经回收。
    if (!active) return pods.length === 0
    const [p] = pods
    if (pods.length !== 1 || p.metadata.deletionTimestamp || p.status.phase !== 'Running' || !ready(p)) return false
    assert.ok(p.spec.nodeName && p.metadata.uid)
    const fields = ['cpu', 'memory', 'ephemeral-storage']
    const resources = p.spec.containers.map(c => ({
      requests: pick(c.resources.requests, fields), limits: pick(c.resources.limits, fields),
    }))
    return { uid: p.metadata.uid, host: p.spec.nodeName, resources }
  }, 90, active ? 'podReady' : 'podZero')
}

function failure(stage, e, round, row) {
  const issue = { stage, round, slot: row?.slot, error: e.name, status: e.statusCode ?? e.status,
    check: e.check, seconds: e.seconds, line: e.stack?.match(/ack-scale\.mjs:(\d+)/)?.[1] }
  report.errors.push(issue)
  console.error('FAIL', JSON.stringify(issue))
}
async function timed(row, field, run) {
  const t = performance.now()
  try { return await run() } finally { row[field] = elapsed(t) }
}
async function batch(items, run) {
  // 一个失败不能提前触发其他实例的清理，尤其是尚在冷启中的 SDK 创建请求。
  const results = await Promise.allSettled(items.map(run))
  const error = results.find(r => r.status === 'rejected')
  if (error) throw error.reason
  return results.map(r => r.value)
}

const path = sid => '/sandboxes/' + sid
async function account(user, role) {
  const q = await user.ui('quota')
  const team = q.teams.find(t => t.id === role)
  assert.ok(team)
  return { account: q.account, limits: pick(q.limits, quotaKeys), teamLimits: pick(team.limits, [...quotaKeys, 'createConcurrency']),
    usage: pick(q.usage, quotaKeys), team: pick(team.usage, quotaKeys) }
}
async function quota(round, users, phase) {
  const current = round.quota[phase] = []
  await batch(users, async (user, i) => {
    const owned = round.rows.filter(r => r.tenant === roles[i] && r.create === 'accepted')
    const base = report.before[i]
    const wanted = { usage: expected(base.usage, owned, phase), team: expected(base.team, owned, phase) }
    await waitFor(async () => {
      const { usage, team } = await account(user, roles[i])
      current[i] = { usage, team }
      return quotaKeys.every(k => usage[k] === wanted.usage[k] && team[k] === wanted.team[k])
    }, 30, phase + 'Quota')
    // 并发超发时，即使账本与实例数恰好一致，也必须把突破硬上限记为失败。
    for (const k of quotaKeys) {
      assert.ok(current[i].usage[k] <= base.limits[k], '账号超出 ' + k)
      assert.ok(current[i].team[k] <= base.teamLimits[k], '工作区超出 ' + k)
    }
  })
}
async function metrics(box, shape, since) {
  const m = await waitFor(async () => {
    const newest = (await box.getMetrics()).at(-1)
    return newest && newest.timestamp.getTime() >= since && newest
  }, 45, 'freshMetrics')
  assert.ok(Number.isFinite(m.cpuUsedPct) && m.cpuUsedPct >= 0 && m.memUsed > 0 && m.diskUsed > 0)
  assert.equal(m.cpuCount, shape.cpuCount)
  assert.equal(m.memTotal, shape.memoryMB * 1048576)
  assert.equal(m.diskTotal, shape.diskSizeMB * 1048576)
  return pick(m, ['timestamp', 'cpuCount', 'cpuUsedPct', 'memUsed', 'memTotal', 'diskUsed', 'diskTotal'])
}
const requestTimeoutMs = config.timeoutSec * 1000
const opts = user => ({ ...user.opts, requestTimeoutMs, retries: 0, debug: false, timeoutMs: 3 * requestTimeoutMs })
const js = async (box, code) => {
  const result = await box.runCode(code, { language: 'javascript', requestTimeoutMs, timeoutMs: requestTimeoutMs })
  assert.equal(result.error, undefined)
  return result.text
}
const file = '/home/user/opensandbox-ack-scale'

async function create(slot, Sandbox) {
  const { row, user, marker, seed } = slot
  const t = performance.now()
  try {
    // 官方 SDK 创建不传平台规格扩展。定向施压时走服务端规格接口创建，仍用原版 SDK 连接和执行。
    if (config.requestedCPU) {
      slot.box = await timed(row, 'createMs', async () => {
        const initial = await user.api('/sandboxes',{templateID:config.template, cpuCount:config.requestedCPU,
          timeout:3*config.timeoutSec, idleSeconds:3*config.timeoutSec, autoPause:true, autoResume:true,
          metadata:{ack_scale:marker}}, 'POST', {'idempotency-key':marker})
        row.sid = initial.sandboxID
        assert.equal(initial.cpuCount,config.requestedCPU)
        return Sandbox.connect(row.sid,opts(user))
      })
    } else slot.box = await timed(row, 'createMs', () => Sandbox.create(config.template, {
      ...opts(user), metadata: { ack_scale: marker }, lifecycle: { onTimeout: 'pause', autoResume: true },
      apiHeaders: { 'idempotency-key': marker },
    }))
  } catch (e) {
    // 只把 SDK 明确返回的 429 计入拒绝。超时、容量不足和业务执行异常都保留为失败。
    if ((e.statusCode ?? e.status) !== 429 || row.sid) throw e
    row.create = 'rejected429'
    return
  }
  row.create = 'accepted'
  const box = slot.box
  row.sid = box.sandboxId
  const result = await timed(row, 'firstCommandMs', () => box.commands.run('printf ' + marker))
  row.coldToOutputMs = elapsed(t)
  assert.equal(result.stdout, marker)
  // 其他槽位可能还在等待节点冷启，先就绪的一方不应在并发屏障处被默认 60 秒空闲策略暂停。
  const info = await user.api(path(row.sid), { idleSeconds: 3 * config.timeoutSec }, 'PATCH')
  assert.equal(info.state, 'running')
  assert.equal(info.clientID, row.tenant)
  assert.equal(info.metadata.ack_scale, marker)
  row.shape = pick(info, shapeKeys)
  row.generation = info.generation
  await box.files.write(file, marker)
  assert.equal(await js(box, 'let count=' + seed + '; count'), String(seed))
  assert.equal(await box.files.read(file), marker)
}
async function capture(slot, phase, nodes) {
  const { row, box, user } = slot
  const info = await user.api(path(row.sid))
  assert.equal(info.state, 'running')
  assert.equal(info.generation, row.generation + Number(phase === 'restored'))
  assert.deepEqual(pick(info, shapeKeys), row.shape)
  const { host, ...observed } = await pod(row.sid, true)
  const nodeUID = nodes.get(host)
  assert.ok(nodeUID, '运行 Pod 未落在已登记业务池')
  row[phase] = { ...observed, nodeUID, generation: info.generation, metrics: await metrics(box, row.shape, Date.now()) }
  if (config.requestedCPU) {
    // 用同一 Pod 的事件验证“资源不足 → 扩池 → 落点”，不采集事件正文与集群地址。
    const events = await readList('/api/v1/namespaces/'+env.OPENSANDBOX_K8S_NAMESPACE+'/events?fieldSelector='+
      encodeURIComponent('involvedObject.uid='+observed.uid))
    const relevant = events.filter(e=>e.involvedObject?.uid===observed.uid)
    const event = (reason,match=()=>true) => relevant.find(e=>e.reason===reason && match(e.message))?.metadata.creationTimestamp
    row[phase].scheduling = {
      insufficient:event('FailedScheduling',s=>/Insufficient (cpu|memory)/.test(s)),
      provision:event('ProvisionNode') || event('TriggeredScaleUp'),
      scheduled:event('Scheduled'),started:event('Started')
    }
  }
  if (phase === 'restored') {
    assert.notEqual(observed.uid, row.running.uid)
    row.continuity = true
  }
}
async function pause({ row, user, box }) {
  const start = performance.now()
  assert.equal(await timed(row, 'pauseMs', () => box.pause({ mode: 'full', requestTimeoutMs })), true)
  const cold = await user.api(path(row.sid))
  assert.equal(cold.state, 'paused')
  assert.equal(cold.pauseMode, 'full')
  assert.ok(cold.snapshotBytes > 0)
  row.snapshotBytes = cold.snapshotBytes
  await pod(row.sid, false)
  row.pauseToZeroMs = elapsed(start)
}
async function wake({ row, user, box, marker, seed }, Sandbox) {
  // 第一条数据请求必须使用深停前的旧客户端。提前 connect 会显式恢复，掩盖自动唤醒故障。
  assert.equal(await timed(row, 'wakeMs', () => js(box, '++count')), String(seed + 1))
  assert.equal(await box.files.read(file), marker)
  const next = await timed(row, 'connectMs', () => Sandbox.connect(row.sid, opts(user)))
  assert.equal(next.sandboxId, row.sid)
  assert.equal(await js(next, '++count'), String(seed + 2))
  assert.equal(await next.files.read(file), marker)
  row.counter = [seed, seed + 1, seed + 2]
}

async function release(slot) {
  const { row, user, marker } = slot
  if (row.create === 'rejected429') return
  // 创建响应丢失时从本工作区找回仅属于本次请求的资源，不能按前缀或整租户清理。
  if (!row.sid) {
    const found = (await user.ui('sandboxes')).filter(s => s.metadata?.ack_scale === marker)
    if (!found.length) return
    assert.equal(found.length, 1)
    row.sid = found[0].sandboxID
    if (found[0].state === 'starting') {
      await user.api('/operations/op-' + row.sid, undefined, 'DELETE', {}, [409])
    }
  }
  await timed(row, 'releaseMs', async () => {
    // 取消启动与删除可能相撞。只重试幂等清理，不重放创建或用户命令。
    await waitFor(async () => {
      try {
        if (slot.box) await slot.box.kill({ requestTimeoutMs })
        else await user.remove(row.sid)
        return true
      } catch (e) {
        if ([409, 429].includes(e.statusCode ?? e.status)) return false
        throw e
      }
    }, config.timeoutSec, 'delete')
    await assert.rejects(user.api(path(row.sid)), e => e.status === 404)
    await pod(row.sid, false)
  })
  row.released = true
}

async function runRound(n, users, Sandbox) {
  const round = { round: n, rows: [], quota: {}, pods: {} }
  report.rounds.push(round)
  const slots = Array.from({ length: parallel }, (_, slot) => {
    const tenant = slot % users.length
    const row = { slot, tenant: roles[tenant] }
    round.rows.push(row)
    return { row, user: users[tenant], marker: randomUUID(), seed: 100 * n + slot }
  })
  let stage = 'create'
  async function phase(name, items, run) {
    stage = name
    await timed(round, name + 'BatchMs', () => batch(items, async slot => {
      try { await run(slot) } catch (e) {
        failure(name, e, n, slot.row)
        throw e
      }
    }))
  }
  const start = performance.now()
  try {
    await phase('create', slots, slot => create(slot, Sandbox))
    const live = slots.filter(s => s.box)
    const admitted = live.map(s => s.row.sid)
    assert.equal(new Set(admitted).size, live.length)
    assert.ok(roles.every(role => live.some(s => s.row.tenant === role)), '至少一个租户未获得服务')
    if (config.require429) assert.ok(live.length < slots.length, '没有出现预期的 429')
    for (const name of ['running', 'paused', 'restored']) {
      if (name === 'paused') await phase('pause', live, pause)
      if (name === 'restored') await phase('wake', live, s => wake(s, Sandbox))
      stage = name
      const nodes = await pool(n, name)
      if (name !== 'paused') await phase(name, live, s => capture(s, name, nodes))
      round.pods[name] = name === 'paused' ? 0 : live.length
      stage = name + 'Quota'
      await quota(round, users, name)
      console.log('ACK', n, name, round.pods[name], 'Pods', elapsed(start) + ' ms')
    }
  } catch (e) {
    if (!report.errors.some(err => err.round === n)) failure(stage, e, n)
  } finally {
    // 即使一项清理失败，仍要回收同轮其他资源，并独立核验账户和工作区用量。
    try {
      await phase('release', slots, release)
      round.pods.released = 0
    } catch { /* phase 已逐项记录 */ }
    try { await quota(round, users, 'released') } catch (e) { failure('releasedQuota', e, n) }
    try { await pool(n, 'released') } catch (e) { failure('releasedPool', e, n) }
    round.elapsedMs = elapsed(start)
    round.summary = summarize(round.rows)
    console.log('ACK', n, 'released', JSON.stringify(round.summary))
  }
}

async function live() {
  assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
  assert.match(env.OPENSANDBOX_K8S_NAMESPACE || '', /^[a-z0-9][a-z0-9-]{0,45}$/)
  assert.equal(env.OPENSANDBOX_EXECUTOR, 'kubernetes')
  assert.ok(/^[a-zA-Z0-9_-]{1,63}$/.test(env.OPENSANDBOX_K8S_NODEPOOL || ''), '需指定业务节点池')
  assert.equal(env.OPENSANDBOX_URL, 'http://127.0.0.1:' + env.OPENSANDBOX_PORT)
  const { client, save } = await import('./runtime.mjs')
  const { Sandbox } = await import('@e2b/code-interpreter')
  const users = []
  try {
    for (const role of roles) users.push(await client(role))
    report.before = await batch(users, (u, i) => account(u, roles[i]))
    assert.equal(new Set(report.before.map(q => q.account)).size, users.length)
    await pool(0, 'before')
    for (let n = 1; n <= config.rounds && !report.errors.length; n++) await runRound(n, users, Sandbox)
    // 等待自然缩容是可选的独立窗口，不延长实例租期，也不请求调度器迁移它们。
    const t = performance.now()
    for (let remaining = config.observeSec * 1000; remaining > 0 && !report.errors.length; remaining = config.observeSec * 1000 - elapsed(t)) {
      await sleep(Math.min(15000, remaining))
      await pool(config.rounds, 'cooldown')
    }
  } catch (e) {
    failure(report.rounds.length ? 'cooldown' : 'setup', e)
  } finally {
    for (const u of users) {
      try { await u.logout() } catch (e) { failure('logout', e) }
    }
    const rows = report.rounds.flatMap(r => r.rows)
    report.summary = summarize(rows)
    report.byTenant = Object.fromEntries(roles.map(role => [role, summarize(rows.filter(r => r.tenant === role))]))
    if (report.pool.length) report.elasticity = elasticity(report.pool, rows)
    report.elapsedMs = elapsed(begin)
    report.ok = !report.errors.length && report.rounds.length === config.rounds && report.summary.verified === report.summary.accepted
    save('ack-scale', report)
    console.log(report.ok ? 'PASS' : 'FAIL', 'ack-scale', JSON.stringify(report.summary), JSON.stringify(report.elasticity))
    if (!report.ok) process.exitCode = 1
  }
}

function simulate() {
  const base = { active: 0, sessions: 0, cpuCount: 0, memoryMB: 0, diskSizeMB: 0, concurrency: 0 }
  const metrics = { cpuUsedPct: 1, memUsed: 1024, diskUsed: 4096 }
  const row = { create: 'accepted', createMs: 1200, continuity: true, released: true, running: { nodeUID: 'a', metrics },
    restored: { nodeUID: 'a', metrics }, shape: { cpuCount: .5, memoryMB: 256, diskSizeMB: 64 } }
  const rows = [row, { ...row, createMs: 800, restored: { nodeUID: 'b', metrics } }]
  assert.deepEqual(expected(base, rows, 'running'), { ...base, sessions: 2, active: 2, cpuCount: 1, memoryMB: 512, diskSizeMB: 128 })
  assert.deepEqual(expected(base, rows, 'paused'), { ...base, sessions: 2, diskSizeMB: 128 })
  assert.deepEqual(expected(base, rows, 'released'), base)
  assert.equal(summarize([row]).crossNode.status, 'not_observed')
  const result = summarize([...rows, { create: 'rejected429', createMs: 9 }, { createMs: 420000 }])
  assert.deepEqual(result.createMs, { n: 2, p50: 800, p95: 1200, max: 1200 })
  assert.equal(result.restored.diskUsed.p95, 4096)
  assert.deepEqual([result.accepted, result.rejected429, result.createFailures, result.crossNode.observed], [2, 1, 1, 1])
  const samples = [['a'], ['a', 'b'], ['a']].map(uids => ({ total: uids.length, uids }))
  assert.deepEqual(elasticity(samples, rows), { initial: 1, peak: 2, final: 1, added: 1, hosted: 1, hostedThenRemoved: 1 })
  console.log('SIMULATION ONLY · 配额、分位、拒绝分类与节点观测判定通过，未连接 OpenSandbox 或集群。', JSON.stringify(config))
}

if (args.length) await live()
else simulate()
