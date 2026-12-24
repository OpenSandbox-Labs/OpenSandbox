// 用两个测试账号逐级加压，只统计当前随机验收空间内自己创建的实例。
import { Sandbox } from '@e2b/code-interpreter'
import { existsSync, readFileSync, readdirSync, statSync, statfsSync } from 'node:fs'
import { arch, availableParallelism, cpus, release, totalmem } from 'node:os'
import { resolve } from 'node:path'
import { assert, client, save, sleep, timed, until } from './runtime.mjs'

const namespace = process.env.OPENSANDBOX_NAMESPACE || ''
assert.match(namespace, /^opensandbox_test_[a-f0-9]{12}$/)
const rounds = Number(process.env.OPENSANDBOX_SOAK_ROUNDS || 4)
assert.ok(Number.isSafeInteger(rounds) && rounds >= 2)
const root = resolve(process.env.OPENSANDBOX_STATE || '.state', 'runs', namespace, 'worker', process.env.OPENSANDBOX_NODE || 'node-local')
const read = file => readFileSync(file, 'utf8').trim()
const users = await Promise.all(['demo', 'other'].map(client))
const started = performance.now()
const elapsed = start => Math.round(performance.now() - start)
const report = {
  timeUTC: new Date().toISOString(), unit: 'ms',
  config: {
    rounds, template: 'base', imageSHA256: read('.cache/image'), node: process.version,
    kernel: release(), arch: arch(), cpu: cpus()[0].model, parallelism: availableParallelism(), memoryBytes: totalmem(),
  },
  attempts: [], ladder: [], resize: { cadenceMs: 20, changes: [] }, cycles: [], failures: [],
}
const live = []
const quotaKeys = ['sessions', 'active', 'cpuCount', 'memoryMB', 'diskSizeMB', 'snapshots', 'concurrency']
const pick = (row, keys) => Object.fromEntries(keys.map(key => [key, row[key]]))
const shape = row => pick(row, ['cpuCount', 'memoryMB', 'diskSizeMB'])
const quota = () => Promise.all(users.map(async user => pick(await user.quota(), quotaKeys)))
const inspect = s => s.user.ui('sandboxes/' + s.sid)
function failure(stage, e) {
  // SDK 异常可能携带请求上下文，只留可定位到脚本的类型、状态和故障窗口。
  const status=e.statusCode ?? e.status ?? e.response?.status
  report.failures.push({ stage, atMs: elapsed(started), error: e.name, status: Number.isInteger(status)?status:undefined, line: e.stack?.match(/soak\.mjs:(\d+)/)?.[1] })
}

// 共享宿主的剩余容量会受其他任务影响。回收断言只比较本轮会话的 cgroup、工作盘和快照。
function physical() {
  const value = { bundles: 0, mounts: 0, files: 0, processes: 0, pids: 0, memoryBytes: 0, cacheBytes: 0, diskBytes: 0, snapshotBytes: 0 }
  const mounts = new Set(read('/proc/self/mountinfo').split('\n').map(line => line.split(' ')[4]))
  for (const { sid } of live) {
    assert.match(sid, /^rl-[a-f0-9]+$/)
    const group = '/sys/fs/cgroup/' + sid
    if (existsSync(group + '/cgroup.events')) {
      value.processes += read(group + '/cgroup.procs').split('\n').filter(Boolean).length
      value.pids += Number(read(group + '/pids.current'))
      value.memoryBytes += Number(read(group + '/memory.current'))
      value.cacheBytes += Number(read(group + '/memory.stat').match(/^file (\d+)$/m)[1])
    }
    const bundle = root + '/' + sid
    if (existsSync(bundle)) value.bundles++
    if (mounts.has(bundle + '/work')) {
      value.mounts++
      const fs = statfsSync(bundle + '/work')
      value.files += readdirSync(bundle + '/work').length
      value.diskBytes += (fs.blocks - fs.bfree) * fs.bsize
    }
    if (existsSync(bundle + '/snapshot/manifest')) {
      // 暂停后的工作盘和内存已分别密封。独立统计两个制品的实际块数，再和清单及 API 对账。
      const dir = bundle + '/snapshot/'
      const manifest = JSON.parse(read(dir + 'manifest'))
      // 当前写入必须使用独立节点密钥。旧格式只读兼容由 checkpoint-keys 套件覆盖。
      assert.equal(manifest.format, 4)
      assert.match(manifest.keyID, /^ck-[a-f0-9]{24}$/)
      assert.equal(manifest.memory, true)
      assert.ok(!existsSync(dir + 'files'))
      const sealed = ['work.enc', 'memory.enc'].map(part => statSync(dir + part))
      const charged = sealed.reduce((sum, file) => sum + file.blocks * 512, 0)
      assert.equal(manifest.bytes, charged)
      value.snapshotBytes += charged
      value.files += sealed.length
    }
  }
  return value
}
async function snapshot() {
  const fs = statfsSync(root)
  const mem = read('/proc/meminfo')
  return {
    host: { availableKiB: Number(mem.match(/^MemAvailable:\s+(\d+)/m)[1]), cachedKiB: Number(mem.match(/^Cached:\s+(\d+)/m)[1]), freeBytes: fs.bavail * fs.bsize },
    owned: physical(), quota: await quota(),
  }
}
async function create(tenant) {
  const user = users[tenant]
  const row = { tenant, index: live.length, atMs: elapsed(started) }
  report.attempts.push(row)
  const start = performance.now()
  let box
  try {
    box = await Sandbox.create('base', { ...user.opts, timeoutMs: 300000, lifecycle: { onTimeout: 'pause', autoResume: true } })
  } catch (e) {
    row.accepted = false
    row.error = e.name
    throw e
  } finally { row.createMs = elapsed(start) }
  const s = { user, sid: box.sandboxId, box, row, marker: 'tenant-' + tenant + '-slot-' + row.index }
  live.push(s)
  assert.equal(await box.isRunning(), true)
  row.readyFromCreateMs = elapsed(start)
  const [first, firstMs] = await timed(() => box.commands.run('printf ' + s.marker + ' > marker; cat marker'))
  row.firstCommandMs = firstMs
  row.coldToOutputMs = elapsed(start)
  assert.equal(first.stdout, s.marker)
  const codeStart = performance.now()
  const result = await box.runCode("let seq=0; console.log('first'); const t=Date.now(); while(Date.now()-t<400){}; seq", {
    language: 'javascript', onStdout: ({ line }) => { if (line === 'first\n') row.firstFrameMs ??= elapsed(codeStart) },
  })
  row.codeDoneMs = elapsed(codeStart)
  assert.ok(row.firstFrameMs < row.codeDoneMs)
  assert.equal(result.text, '0')
  row.shape = shape((await inspect(s)).actual)
  row.accepted = true
}
async function tier() {
  const level = { active: live.length, commands: [], quota: await quota() }
  report.ladder.push(level)
  // 相同目录下同时读回各自写入的标记，拒绝或失败样本与成功延迟分开保留。
  const t = performance.now()
  const outcomes = await Promise.allSettled(live.map(async ({ box, row, marker }) => {
    const start = performance.now()
    const sample = { tenant: row.tenant, index: row.index }
    level.commands.push(sample)
    try {
      // 首字节等待包含路由、排队和 Guest 启动开销。保留整段耗时，避免把 sleep 算成排队。
      const cmd = await box.commands.run('printf ready; sleep 0.2; cat marker', {
        onStdout: chunk => { if (chunk) sample.firstOutputMs ??= elapsed(start) },
      })
      assert.equal(cmd.stdout, 'ready' + marker)
      assert.ok(Number.isFinite(sample.firstOutputMs))
      sample.ok = true
    } catch (e) {
      sample.ok = false
      sample.error = e.name
      throw e
    } finally { sample.ms = elapsed(start) }
  }))
  level.batchMs = elapsed(t)
  const err = outcomes.find(item => item.status === 'rejected')
  if (err) throw err.reason
  assert.equal(level.quota.reduce((n, q, i) => n + q.active - report.before.quota[i].active, 0), level.active)
}
async function boundary() {
  const row = { tenant: 0, index: live.length, atMs: elapsed(started) }
  report.attempts.push(row)
  // 直接观察第四个创建请求的 HTTP 状态，避免将 SDK 超时误认为平台配额拒绝。
  const t = performance.now()
  let extra
  try {
    extra = await users[0].api('/sandboxes', { templateID: 'base' })
    row.accepted = true
  } catch (e) {
    row.accepted = false
    row.status = e.status
  }
  row.createMs = elapsed(t)
  if (extra) await users[0].remove(extra.sandboxID)
  assert.equal(row.status, 429)
  const neighbor = live[1]
  const [cmd, ms] = await timed(() => neighbor.box.commands.run('cat marker'))
  row.neighborMs = ms
  assert.equal(cmd.stdout, neighbor.marker)
  report.peak = await snapshot()
  assert.deepEqual(report.peak.quota.map((q, i) => q.active - report.before.quota[i].active), [2, 1])
  assert.equal(report.peak.owned.mounts, 3)
  assert.ok(report.peak.owned.processes >= 3 && report.peak.owned.files >= 3)
}
async function resize({ user, sid, box, row }) {
  const series = report.resize
  // 同一 Guest 进程按单调时钟采样。墙钟用于与 HTTP 变配窗口对齐，间隙含调度和文件写入时间。
  await box.files.write('pulse.cjs', `const fs=require('node:fs')
let count=0
const timer=setInterval(() => {
  fs.appendFileSync('ticks', [Date.now(), Number(process.hrtime.bigint()/1000n), process.pid].join(',')+'\\n')
  if (++count === 10) fs.writeFileSync('pulse.ready','1')
  if (fs.existsSync('stop')) clearInterval(timer)
}, ${series.cadenceMs})`)
  const h = await box.commands.run('node pulse.cjs', { background: true, timeoutMs: 20000 })
  const done = h.wait().catch(e => e)
  // 正在追加的文件受版本一致性保护。由写者发布就绪标记，等它停止后再校验全量样本。
  await until(() => box.files.exists('pulse.ready'), '后台采样', 6)
  for (const target of [{ cpuCount: 1.5, memoryMB: 512, diskSizeMB: 128 }, row.shape]) {
    const change = { target, from: Date.now() }
    series.changes.push(change)
    const [state, ms] = await timed(() => user.api('/sandboxes/' + sid + '/resources', target, 'PATCH'))
    change.to = Date.now()
    change.requestMs = ms
    change.actual = shape(state.actual)
    assert.deepEqual(change.actual, target)
    await sleep(250)
  }
  await box.files.write('stop', '1')
  assert.equal((await done).exitCode, 0)
  const ticks = (await box.files.read('ticks')).trim().split('\n').map(line => line.split(',').map(Number))
  assert.equal(new Set(ticks.map(tick => tick[2])).size, 1)
  series.ticks = ticks.map(([wall, us], i) => ({
    wall, gapMs: i ? (us - ticks[i - 1][1]) / 1000 : 0,
  }))
  const gaps = series.ticks.slice(1)
  assert.ok(gaps.every(t => t.gapMs > 0))
  const baseline = gaps.filter(t => t.wall < series.changes[0].from)
  assert.ok(baseline.length >= 9 && ticks.at(-1)[0] > series.changes.at(-1).to)
  series.baselineMaxGapMs = Math.max(...baseline.map(t => t.gapMs))
  for (const change of series.changes) {
    const affected = gaps.filter((t, i) => t.wall >= change.from && ticks[i][0] <= change.to)
    assert.ok(affected.length)
    change.maxGapMs = Math.max(...affected.map(t => t.gapMs))
  }
  series.maxGapMs = Math.max(...series.changes.map(c => c.maxGapMs))
}
async function cycle(s, round) {
  const row = { round, wake: round % 2 ? 'manual' : 'auto', atMs: elapsed(started) }
  report.cycles.push(row)
  const [ok, ms] = await timed(() => s.box.pause())
  row.pauseMs = ms
  assert.equal(ok, true)
  const cold = await inspect(s)
  row.paused = physical()
  assert.equal(cold.state, 'paused')
  assert.equal(cold.populated, false)
  assert.ok(cold.snapshotBytes > 0 && cold.snapshotBytes === row.paused.snapshotBytes)
  assert.ok(!row.paused.processes && !row.paused.mounts && row.paused.files > 0)
  row.pausedQuota = pick(await s.user.quota(), quotaKeys)
  assert.equal(row.pausedQuota.active, report.before.quota[0].active)
  const start = performance.now()
  if (row.wake === 'manual') {
    s.box = await Sandbox.connect(s.sid, s.user.opts)
    row.connectMs = elapsed(start)
  }
  const output = await s.box.runCode('++seq', { language: 'javascript' })
  row.wakeToOutputMs = elapsed(start)
  row.counter = Number(output.text)
  assert.equal(row.counter, round)
  assert.equal(await s.box.files.read('marker'), s.marker)
  const hot = await inspect(s)
  row.generation = hot.generation
  row.resumed = physical()
  assert.equal(hot.generation, cold.generation + 1)
  assert.ok(hot.populated && row.resumed.mounts === 1 && row.resumed.processes > 0 && !row.resumed.snapshotBytes)
  // 显式长跑时保持在默认每分钟 60 核的滚动准入预算内。
  if (rounds > 50) await sleep(Math.max(0, 1150 - (elapsed(started) - row.atMs)))
}
async function destroy(s) {
  const [, ms] = await timed(() => s.user.remove(s.sid))
  s.row.releaseMs = ms
  s.removed = true
}
function latency(rows, key) {
  const values = rows.map(row => row[key]).filter(Number.isFinite).sort((a, b) => a - b)
  const at = p => values[Math.ceil(values.length * p) - 1]
  return { count: values.length, p50: at(.50), p95: at(.95), max: at(1) }
}

let stage = 'setup'
try {
  report.before = await snapshot()
  report.config.activeLimits = await Promise.all(users.map(async u => (await u.ui('quota')).limits.active))
  assert.deepEqual(report.config.activeLimits, [2, 2])
  for (const tenant of [0, 1, 0]) {
    stage = 'create-' + live.length
    await create(tenant)
    stage = 'tier-' + live.length
    await tier()
  }
  stage = 'admission'
  await boundary()
  await destroy(live[2])
  await destroy(live[1])
  stage = 'resize'
  await resize(live[0])
  for (let round = 1; round <= rounds; round++) {
    stage = 'cycle-' + round
    await cycle(live[0], round)
    if (round % 25 === 0) save('soak', report)
  }
  report.beforeRelease = await snapshot()
} catch (e) { failure(stage, e) }
finally {
  for (const s of live) if (!s.removed) await destroy(s).catch(e => failure('delete', e))
  try {
    await until(async () => {
      report.after = await snapshot()
      return ['owned', 'quota'].every(key => JSON.stringify(report.after[key]) === JSON.stringify(report.before[key]))
    }, '容量与额度归还', 8)
    report.reclaimed = true
  } catch (e) { failure('cleanup', e) }
  for (const user of users) await user.logout().catch(e => failure('logout', e))
  const accepted = report.attempts.filter(a => a.accepted && a.releaseMs != null)
  report.latency = Object.fromEntries(['createMs', 'readyFromCreateMs', 'firstCommandMs', 'firstFrameMs', 'releaseMs'].map(key => [key, latency(accepted, key)]))
  report.latency.pauseMs = latency(report.cycles, 'pauseMs')
  for (const mode of ['manual', 'auto']) report.latency[mode + 'ToOutputMs'] = latency(report.cycles.filter(r => r.wake === mode), 'wakeToOutputMs')
  report.elapsedMs = elapsed(started)
  report.ok = !report.failures.length
  save('soak', report)
}
if (!report.ok) console.error('FAIL soak', report.failures)
else console.log('PASS 双租户阶梯 1→2→3，第四次同租户超额拒绝，变配窗口最大间隙', report.resize.maxGapMs, 'ms，深停恢复', rounds, '轮，资源已回收')
process.exit(report.ok ? 0 : 1)
