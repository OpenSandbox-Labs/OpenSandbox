import { reserveSlots } from './cost-node.mjs'
// 仅在一次性验收库中申请额度，节点容量和宿主安全余量仍然生效。
import { existsSync, readFileSync, statfsSync } from 'node:fs'
import { cpus, release, totalmem } from 'node:os'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, timed, until } from './runtime.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const requested = Number(env.STATE_COST_FORKS || 10)
assert.ok(Number.isInteger(requested) && requested >= 2 && requested <= 10)
const user = await client(), admin = await client('admin')
const opts = { ...user.opts, timeoutMs: 300000, requestTimeoutMs: 180000 }
const before = await user.quota()
const ids = new Set()
const file = '/home/user/state-cost'
const shape = { cpuCount: 0.25, memoryMB: 256, diskSizeMB: 64 }
const read = path => readFileSync(path, 'utf8').trim()
const counter = id => '/sys/fs/cgroup/' + id + '/memory.current'
const bytes = box => Number(read(counter(box.sandboxId)))
const report = {
  timeUTC: new Date().toISOString(), cpu: cpus()[0].model, memoryBytes: totalmem(), kernel: release(),
  image: read('.cache/image'), node: process.version, shape, requested, deep: [],
  method: 'local gVisor, serial single samples, no cache flush, cgroup v2 memory.current including cache',
}
async function python(box, code, expected) {
  const result = await box.runCode(code, { language: 'python' })
  assert.equal(result.error, undefined)
  assert.equal(result.text, String(expected))
}
let template
async function create(mib) {
  console.log('state-cost payload MiB', mib)
  const box = await Sandbox.create(template.id, opts)
  ids.add(box.sandboxId)
  await box.files.write(file, 'seed')
  // 每页实际写入，避免只测到虚拟地址预留。
  await python(box, `payload = bytearray([41]) * (${mib} * 1048576)\npayload[0]`, 41)
  return box
}
const check = box => python(box, 'payload[0] + payload[-1]', 82)
async function cycle(box, light) {
  const path = '/sandboxes/' + box.sandboxId
  const initial = await user.api(path)
  const runningBytes = bytes(box)
  const [ok, pauseMs] = await timed(() => light ? user.api(path + '/pause', { mode:'light' }) : box.pause())
  if (!light) assert.equal(ok, true)
  const paused = await user.api(path)
  if (light) assert.equal(paused.sleepMode, 'light')
  else {
    assert.equal(paused.pauseMode, 'full')
    assert.ok(paused.snapshotBytes > 0)
  }
  const pausedBytes = existsSync(counter(box.sandboxId)) ? bytes(box) : 0
  const start = performance.now()
  const [awake, connectMs] = await timed(() => Sandbox.connect(box.sandboxId, opts))
  await check(awake)
  const firstResultMs = Math.round(performance.now() - start)
  assert.equal(await awake.files.read(file), 'seed')
  assert.equal((await user.api(path)).generation, initial.generation + Number(!light))
  return { runningBytes, pausedBytes, snapshotBytes: paused.snapshotBytes, pauseMs, connectMs, firstResultMs, restoredBytes: bytes(awake) }
}
async function batch(source) {
  const node = (await admin.ui('pools')).flatMap(p => p.nodes).find(n => n.id === (env.OPENSANDBOX_NODE || 'node-local'))
  const fs = statfsSync(env.OPENSANDBOX_STATE || '.state')
  const availableMiB = Number(read('/proc/meminfo').match(/^MemAvailable:\s+(\d+)/m)[1]) / 1024
  const freeMiB = fs.bavail * fs.bsize / 1048576
  const slots = Object.entries({ active:1, ...shape }).map(([k,v]) => node.remaining[k] / v)
  const count = Math.floor(Math.min(requested, ...slots, (availableMiB-1024)/320, (freeMiB-1024)/448))
  const row = report.fork = { count, availableMiB, freeMiB, remaining: node.remaining }
  assert.ok(count >= 2, '宿主安全余量不足以验证两个分支')
  const { limits, usage } = await user.ui('quota')
  for (const [metric, per] of Object.entries({ sessions:1, active:1, ...shape })) {
    const target = usage[metric] + count * per
    if (target <= limits[metric]) continue
    const app = await user.ui('applications', { metric, target, reason:'批量 Fork 成本验收' })
    await admin.ui('applications/'+app.id, { status:'approved', review:'一次性测试空间' })
  }
  row.sourceBytes = bytes(source)
  const start = performance.now()
  const [results, forkMs] = await timed(() => Sandbox.fork(source.sandboxId, { ...opts, count }))
  const children = results.filter(x => !(x instanceof Error))
  for (const box of children) ids.add(box.sandboxId)
  Object.assign(row, { forkMs, successes:children.length, errors:results.filter(x => x instanceof Error).map(x => x.name) })
  assert.equal(children.length, count)
  assert.equal(ids.size, count + 1)
  row.childBytes = children.map(bytes)
  row.incrementBytes = bytes(source) - row.sourceBytes + row.childBytes.reduce((a,b) => a+b, 0)
  row.meanIncrementBytes = Math.round(row.incrementBytes / count)
  await check(children[0])
  row.firstResultMs = Math.round(performance.now() - start)
  for (const [i, child] of children.entries()) {
    await check(child)
    assert.equal(await child.files.read(file), 'seed')
    await child.files.write(file, String(i))
    await python(child, 'payload[0] = '+i+'\npayload[0]', i)
  }
  for (const [i, child] of children.entries()) {
    assert.equal(await child.files.read(file), String(i))
    await python(child, 'payload[0]', i)
  }
  await check(source)
  assert.equal(await source.files.read(file), 'seed')
  row.isolated = true
}
try {
  await reserveSlots(admin, requested + 1)
  template = await user.ui('templates', { name:'state-cost', ...shape })
  for (const payloadMiB of [1, 16, 64]) {
    const box = await create(payloadMiB)
    if (payloadMiB === 1) report.light = { payloadMiB, ...await cycle(box, true) }
    report.deep.push({ payloadMiB, ...await cycle(box, false) })
    await user.remove(box.sandboxId)
    ids.delete(box.sandboxId)
  }
  await batch(await create(1))
  report.passed = true
} catch (error) {
  report.failure = { name:error.name, status:error.status, line:error.stack?.match(/state-cost\.mjs:(\d+)/)?.[1] }
  throw error
} finally {
  try {
    for (const id of [...ids].reverse()) await user.remove(id)
    if (template) await user.ui('templates/'+template.id, undefined, 'DELETE')
    await until(async () => {
      const after = await user.quota()
      return ['sessions','active','memoryMB','cpuCount','diskSizeMB','templates','snapshots'].every(k => after[k] === before[k])
        && [...ids].every(id => !existsSync(counter(id)))
    }, '回收实例和配额')
    report.cleaned = true
  } finally {
    save('state-cost', report)
    await Promise.all([user.logout(), admin.logout()])
  }
}
console.log('PASS state-cost', report)
