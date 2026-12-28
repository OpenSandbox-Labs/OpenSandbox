// 只在验收命名空间内用真实配额触发批量部分失败，避免占用普通用户的名额。
import { Sandbox, SandboxNotFoundError } from '@e2b/code-interpreter'
import { assert, client, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client()
const admin = await client('admin')
const app = await owner.ui('applications', { metric: 'active', target: 4, reason: '并行分支验收' })
await admin.ui('applications/' + app.id, { status: 'approved', review: '限隔离测试工作区' })
await admin.logout()
const outsider = await client('other')
const { limits, usage } = await owner.ui('quota')
const count = limits.active - usage.active
assert.ok(count >= 3 && count <= 20, '需要 3–20 个空闲实例名额，以验证两个独立分支和逐项超额错误')
const opts = { ...owner.opts, timeoutMs: 300_000, requestTimeoutMs: 120_000 }
const path = '/home/user/fork-state.txt'
const ids = new Set()
async function memory(box, code) {
  const value = await box.runCode(code, { language: 'javascript' })
  assert.equal(value.error, undefined)
  return value.text
}

try {
  const source = await Sandbox.create('code-interpreter-v1', opts)
  const id = source.sandboxId
  ids.add(id)
  await source.files.write(path, 'seed')
  assert.equal(await memory(source, 'let forkValue = 41; forkValue'), '41')
  // 捕获时后台线程持续写盘。若先恢复源进程再打包工作盘，子实例文件会超前于内存中的写入位置。
  const writing = await source.runCode(`
import threading, time, os
journal = open('journal', 'wb', buffering=0)
done = threading.Event()
def record():
    while not done.is_set():
        journal.write(b'x')
        time.sleep(.002)
writer = threading.Thread(target=record, daemon=True)
writer.start()
`)
  assert.equal(writing.error, undefined)
  const before = await source.getInfo()
  const generation = async () => (await owner.api('/sandboxes/' + id)).generation
  const original = await generation()
  await assert.rejects(Sandbox.fork(id, outsider.opts), SandboxNotFoundError)
  for (const count of [0, 21]) {
    await assert.rejects(owner.api('/sandboxes/' + id + '/fork', { count }), e => e.status === 400)
  }

  // 源实例已占一个名额，最后至少有一个分支应被拒绝，成功项仍能通过 SDK 操作。
  const started = performance.now()
  const results = await Sandbox.fork(id, { ...opts, count, timeoutMs: 180_000 })
  console.log('batch fork wall ms', Math.round(performance.now() - started))
  const children = results.filter(result => !(result instanceof Error))
  assert.ok(results.slice(0, children.length).every(child => !(child instanceof Error)))
  for (const child of children) ids.add(child.sandboxId)
  assert.equal(results.length, count)
  assert.equal(ids.size, children.length + 1)
  assert.ok(children.length >= 2, '至少两个分支应创建成功')
  assert.ok(results.some(result => result instanceof Error && result.message), '缺少逐项错误')
  const after = await source.getInfo()
  assert.equal(after.sandboxId, id)
  assert.equal(after.endAt.getTime(), before.endAt.getTime())
  // 原地分叉必须保留父进程，不允许用重建后的同名实例冒充。
  assert.equal(await generation(), original, '分叉重建了父实例')
  assert.equal((await owner.quota()).active, usage.active + ids.size)
  console.log('PASS 官方 Sandbox.fork 批量返回、越权隐藏、数量边界、源租约与配额', children.length, '/', count)

  // 一次批量操作只有一个恢复点。回收临时检查点不能影响已恢复实例。
  const tree = await owner.api('/sandboxes/' + id + '/lineage')
  const parents = new Set(children.map(child => tree.nodes.find(n => n.id === child.sandboxId).parentID))
  assert.equal(parents.size, 1)
  const point = tree.nodes.find(n => parents.has(n.id))
  assert.equal(point.parentID, id)
  assert.equal(point.state, 'deleted')
  await Promise.all([source,...children].map(async box => {
    const check = await box.runCode(`
done.set()
writer.join(5)
assert not writer.is_alive()
assert journal.tell() == os.stat('journal').st_size > 0
journal.close()
`)
    assert.equal(check.error, undefined)
  }))
  console.log('PASS 父子后台写入的内存位置与文件长度一致')
  const [left, right] = children
  for (const box of [left, right, source]) {
    assert.equal(await box.files.read(path), 'seed')
    assert.equal(await memory(box, 'forkValue'), '41')
  }
  await left.files.write(path, 'left')
  assert.equal(await memory(left, '++forkValue'), '42')
  await source.files.write(path, 'source')
  assert.equal(await memory(source, 'forkValue += 10'), '51')
  for (const [box, file, value] of [[left, 'left', '42'], [right, 'seed', '41'], [source, 'source', '51']]) {
    assert.equal(await box.files.read(path), file)
    assert.equal(await memory(box, 'forkValue'), value)
  }
  console.log('PASS 官方 Sandbox.fork 工作盘与内存继承、分支隔离、源实例继续执行')
} finally {
  await Promise.all([...ids].reverse().map(id => owner.remove(id)))
  await until(async () => (await owner.quota()).active === usage.active, '归还 fork 实例配额')
  await Promise.all([owner.logout(), outsider.logout()])
}
