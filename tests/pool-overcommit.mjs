// 专用命名空间，单节点空池。两份真实会话逐项验证聚合容量，不修改租户配额。
import { readFileSync } from 'node:fs'
import { assert, client, request } from './runtime.mjs'
import { randomUUID } from 'node:crypto'
assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[0-9a-f]{12}$/)
const admin = await client('admin'), tenant = await client()
const pool = async (id = 'pool-local') => (await admin.ui('pools')).find(p => p.id === id)
const initial = await pool()
assert.equal(initial.nodes.length, 1)
assert.equal(initial.allocated.active, 0)
const node = initial.nodes[0], reason = '资源池超卖验收'
const change = overcommit => admin.ui('pools/pool-local', { reason, overcommit }, 'PATCH')
const setNode = async limits => admin.ui('nodes/' + node.id, {
  revision: (await pool()).nodes[0].revision, reason, limits
}, 'PATCH')
const shape = { cpuCount: 0.5, memoryMB: 256, diskSizeMB: 128 }
const sessions = []
const create = async () => {
  const { sandboxID } = await tenant.api('/sandboxes', { poolID: initial.id, timeout: 240, ...shape })
  sessions.push(sandboxID)
}
let extra
try {
  const independent = { cpu: 1.25, memory: 1.5, disk: 3 }
  // 值班人员可调整停调状态，但不得放大节点承诺容量。
  const { ticket } = await request('/admin/tickets', {
    'x-admin-key': readFileSync(process.env.OPENSANDBOX_STATE + '/admin.key', 'utf8').trim()
  }, { role: 'ops', operator: 'overcommit' })
  const { session } = await request('/ops/login', { 'x-opensandbox-ticket': ticket }, {})
  const login = { 'x-opensandbox-session': session }
  try {
    await assert.rejects(request('/admin/api/pools/pool-local', login,
      { reason, overcommit: independent }, 'PATCH'), e => e.status === 403)
  } finally {
    await request('/ops/login', login, undefined, 'DELETE')
  }
  extra = (await admin.ui('pools', { name: '验收-' + randomUUID(), kind: 'gvisor', overcommit: independent })).id
  for (const invalid of [null, {}, { ...independent, cpu: 16.1 }, { ...independent, memory: 0.9 },
    { ...independent, disk: 5 }, { ...independent, cpu: '2' }, { ...independent, active: 2 }]) {
    await assert.rejects(change(invalid), e => e.status === 400)
  }
  await change({ cpu: 1, memory: 1, disk: 1 })
  await setNode({ ...shape, active: 2, reservePercent: 0 })
  await create()
  for (const ratios of [{ cpu: 1, memory: 2, disk: 2 }, { cpu: 2, memory: 1, disk: 2 }, { cpu: 2, memory: 2, disk: 1 }]) {
    await change(ratios)
    await assert.rejects(create(), e => e.status === 503)
  }
  await change({ cpu: 2, memory: 2, disk: 2 })
  await create()
  const result = await pool()
  for (const [k, v] of Object.entries(shape)) {
    assert.equal(result.baseCapacity[k], v)
    assert.equal(result.capacity[k], v * 2)
    assert.equal(result.allocated[k], v * 2)
  }
  assert.equal(result.capacity.active, 2)
  assert.deepEqual((await pool(extra)).overcommit, independent)
  await change({ cpu: 1, memory: 1, disk: 1 })
  assert.equal((await pool()).allocated.active, 2)
  for (const sid of sessions) assert.equal((await tenant.api('/sandboxes/' + sid)).sandboxID, sid)
  console.log('PASS 多池超卖独立、非法参数拒绝、三维实际准入、并发不放大、下调保留会话')
} finally {
  try { await Promise.all(sessions.map(id => tenant.remove(id))) } finally {
    await setNode({ reservePercent: 0, ...node.limits })
    await change(initial.overcommit)
    if (extra) await admin.ui('pools/' + extra, { reason }, 'DELETE')
  }
}
