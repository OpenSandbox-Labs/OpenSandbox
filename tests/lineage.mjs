import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client()
const admin = await client('admin')
const app = await owner.ui('applications', { metric: 'active', target: 4, reason: '并行分支验收' })
await admin.ui('applications/' + app.id, { status: 'approved', review: '限隔离测试工作区' })
await admin.logout()
const other = await client('other')
const ids = []
let snapshot
async function create(templateID) {
  const { sandboxID } = await owner.api('/sandboxes', { templateID, timeout: 300 })
  ids.push(sandboxID)
  return sandboxID
}
const path = id => '/sandboxes/' + id + '/lineage'
try {
  const root = await create('code-interpreter-v1')
  await assert.rejects(other.api(path(root)), e => e.status === 404)
  snapshot = (await owner.api('/sandboxes/' + root + '/snapshots', { memory: false })).snapshotID
  const child = await create(snapshot)
  const before = await owner.api(path(root))
  assert.equal(before.nodes.find(n => n.id === snapshot).state, 'ready')
  await owner.api('/snapshots/' + snapshot, undefined, 'DELETE')
  const deleted = snapshot
  snapshot = null
  const branches = await owner.api('/sandboxes/' + child + '/fork', { count: 2, memory: false })
  for (const row of branches) if (row.sandbox) ids.push(row.sandbox.sandboxID)
  assert.equal(ids.length, 4)
  // 从叶子回查，必须包含兄弟分支，以及手动删除和自动回收的两个分叉点。
  const tree = await owner.api(path(ids[2]))
  assert.deepEqual(tree, await owner.api(path(root)))
  assert.equal(tree.nodes.length, 6)
  const byID = new Map(tree.nodes.map(n => [n.id, n]))
  assert.equal(byID.get(child).parentID, deleted)
  assert.equal(byID.get(deleted).parentID, root)
  const fork = byID.get(ids[2]).parentID
  assert.equal(byID.get(ids[3]).parentID, fork)
  assert.equal(byID.get(fork).parentID, child)
  for (const id of [fork, deleted]) {
    assert.equal(byID.get(id).kind, 'snapshot')
    assert.equal(byID.get(id).state, 'deleted')
  }
  console.log('PASS 嵌套分叉、兄弟分支、回收快照溯源与工作区隔离')
} finally {
  if (snapshot) await owner.api('/snapshots/' + snapshot, undefined, 'DELETE', {}, [404])
  await Promise.all(ids.map(id => owner.remove(id)))
  await Promise.all([owner.logout(), other.logout()])
}
