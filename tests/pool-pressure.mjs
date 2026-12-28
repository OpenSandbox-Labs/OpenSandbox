// 使用独立测试池验证策略，避免调低在用节点的安全线。
import { readFileSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { assert, client, request } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[0-9a-f]{12}$/)
const admin = await client('admin'), tenant = await client()
const reason = '节点池压力策略验收'
const defaults = { mode: 'auto', triggerPercent: 85, stopPercent: 75,
  maxConcurrent: 1, cooldownSeconds: 300, pauseOnNoTarget: true }
const name = 'pressure-' + randomUUID()
const create = pressurePolicy => admin.ui('pools', { name, kind: 'gvisor', pressurePolicy })
const pools = () => admin.ui('pools')
const initial = await pools()
const local = initial.find(p => p.id === 'pool-local')
assert.ok(local.nodes.length > 0)
for (const n of local.nodes) {
  assert.ok(Number.isInteger(n.estimatedSlots) && n.estimatedSlots >= 0)
  assert.ok(n.estimatedSlots <= n.remaining.active)
  if (!n.schedulable) assert.equal(n.estimatedSlots, 0)
  assert.ok(Array.isArray(n.pressureEvents) && n.pressureEvents.length <= 10)
  assert.ok(n.sharedBytes === null || n.sharedBytes >= 0)
  assert.ok(n.reclaimedBytes === null || Number.isInteger(n.reclaimedBytes))
  for (const k of ['active', 'cpuCount', 'memoryMB', 'diskSizeMB']) {
    const factor = k === 'active' ? 1 : (100 - (n.limits.reservePercent ?? 0)) / 100
    const free = Math.max(0, n.effectiveLimits[k] * factor - n.allocated[k] - n.reserved[k])
    assert.ok(Math.abs(free - n.remaining[k]) < 1e-6)
  }
  for (const k of ['cpu', 'memory', 'disk']) {
    assert.ok(n.effectiveOvercommit[k] >= 1 && n.effectiveOvercommit[k] <= local.overcommit[k])
  }
}
const me = await tenant.ui('me')
for (const p of me.pools) {
  assert.ok(!('pressurePolicy' in p || 'nodes' in p || 'pressureEvents' in p))
}
await assert.rejects(create({ mode: 'unknown' }), { status: 400 })
const created = await create({ mode: 'observe' })
const endpoint = 'pools/' + created.id
const change = pressurePolicy => admin.ui(endpoint, { reason, pressurePolicy }, 'PATCH')
try {
  assert.deepEqual(created.overcommit, { cpu: 1, memory: 1, disk: 1 })
  assert.deepEqual(created.pressurePolicy, { ...defaults, mode: 'observe' })
  for (const bad of [null, [], { mode: 'x' }, { triggerPercent: 91 }, { triggerPercent: 69, stopPercent: 55 },
    { stopPercent: 85 }, { stopPercent: 49 }, { maxConcurrent: 0 }, { maxConcurrent: 17 },
    { cooldownSeconds: -1 }, { cooldownSeconds: 86401 }, { pauseOnNoTarget: 'false' }, { unsafe: true }]) {
    await assert.rejects(change(bad), { status: 400 })
  }
  const patch = { stopPercent: 60, triggerPercent: 70, maxConcurrent: 2, cooldownSeconds: 0, pauseOnNoTarget: false }
  assert.deepEqual((await change(patch)).pressurePolicy, { ...created.pressurePolicy, ...patch })
  await change({ mode: 'off' })
  const { ticket } = await request('/admin/tickets', {
    'x-admin-key': readFileSync(process.env.OPENSANDBOX_STATE + '/admin.key', 'utf8').trim()
  }, { role: 'ops', operator: 'pressure' })
  const { session } = await request('/ops/login', { 'x-opensandbox-ticket': ticket }, {})
  const login = { 'x-opensandbox-session': session }
  try {
    await assert.rejects(request('/admin/api/' + endpoint, login,
      { reason, pressurePolicy: defaults }, 'PATCH'), { status: 403 })
  } finally {
    await request('/ops/login', login, undefined, 'DELETE')
  }
  assert.deepEqual((await pools()).find(p => p.id === created.id).pressurePolicy, { ...patch, mode: 'off' })
  assert.deepEqual((await change(defaults)).pressurePolicy, defaults)
  console.log('PASS 节点池策略默认值、校验、部分更新、权限与节点余量估算')
} finally {
  await admin.ui(endpoint, { reason }, 'DELETE')
}
