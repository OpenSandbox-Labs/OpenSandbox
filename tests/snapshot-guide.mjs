// 以官方 SDK 验证快照指南中的实例方法、静态方法、分页与两种恢复入口。
import { randomBytes } from 'node:crypto'
import { Sandbox } from 'e2b'
import { assert, client, root } from './runtime.mjs'

const user = await client()
process.env.E2B_API_URL = root
const opts = { ...user.opts, requestTimeoutMs: 300_000 }
const name = 'deps-' + randomBytes(5).toString('hex')
const source = await Sandbox.create('base', opts)
const sandboxId = source.sandboxId
const pending = new Set()
const record = item => {
  assert.match(item.snapshotId,/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/)
  pending.add(item.snapshotId)
  return item
}
async function list(filter) {
  const pages = Sandbox.listSnapshots({ ...opts, sandboxId, name: filter, limit: 1 })
  const rows = []
  while (pages.hasNext) rows.push(...await pages.nextItems())
  return rows.map(row => row.snapshotId)
}
try {
  await source.files.write('/home/user/state.json', '{"step":1}')
  const first = record(await source.createSnapshot({ name, requestTimeoutMs: 300_000 }))
  const [qualified] = first.names
  assert.ok(qualified.endsWith('/' + name + ':default'))
  assert.notEqual(first.snapshotId, qualified)
  const short = qualified.slice(0, -':default'.length)
  const second = record(await Sandbox.createSnapshot(sandboxId, { ...opts, name: short + ':v1', mode: 'filesystem' }))
  const unnamed = record(await source.createSnapshot({ mode: 'filesystem', requestTimeoutMs: 300_000 }))
  assert.deepEqual(unnamed.names, [])
  assert.deepEqual(second.names, [short + ':v1'])
  assert.deepEqual(await list(), [unnamed.snapshotId, second.snapshotId, first.snapshotId])
  assert.deepEqual(await list(name), [second.snapshotId, first.snapshotId])
  assert.deepEqual(await list(short + ':v1'), [second.snapshotId])
  assert.deepEqual(await list(name + ':'), [first.snapshotId])
  assert.deepEqual(await list(name.slice(0, -1)), [])
  const path = '/sandboxes/' + sandboxId + '/snapshots'
  await assert.rejects(user.api(path, { name: short }), e => e.status === 409)
  await assert.rejects(user.api(path, { name: 'wrong-team/' + name }), e => e.status === 404)
  await assert.rejects(user.api('/snapshots?limit=101'), e => e.status === 400)
  assert.equal((await user.api('/snapshots/' + first.snapshotId)).retentionSeconds, 604800)
  assert.ok(await source.kill())
  for (const key of [short, unnamed.snapshotId]) {
    const copy = await Sandbox.create(key, opts)
    try {
      assert.equal(await copy.files.read('/home/user/state.json'), '{"step":1}')
    } finally {
      await copy.kill()
    }
  }
  assert.ok(await Sandbox.deleteSnapshot(second.names[0], opts))
  pending.delete(second.snapshotId)
  assert.deepEqual(await list(name), [first.snapshotId])
  console.log('PASS SDK 快照全名、标签、分页、无名快照、源销毁后恢复与全名删除')
} finally {
  await source.kill().catch(() => {})
  for (const key of pending) await Sandbox.deleteSnapshot(key, opts)
}
