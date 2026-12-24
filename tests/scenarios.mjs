// 三个固定任务共享文件名和执行流程，每个任务使用独立 gVisor 环境，不依赖模型或公网。
import { Sandbox, CommandExitError } from '@e2b/code-interpreter'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { assert, client, save, timed, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const users = await Promise.all(['demo', 'other'].map(client))
const hash = text => createHash('sha256').update(text).digest('hex')
const input = [
  { id: 'sum-cents', tenant: 0, values: [109, 38, 25], expected: 172,
    answer: 'xs.reduce((a, b) => a + b, 0)', exit: 0 },
  { id: 'unique-items', tenant: 0, values: ['a', 'a', 'b'], expected: 2,
    answer: 'xs.length', exit: 1 },
  { id: 'max-latency', tenant: 1, values: [91, 25, 47], expected: 91,
    answer: 'new Promise(resolve => setTimeout(() => resolve(Math.max(...xs)), 30000))', exit: 124 },
]
const base = 'export const solve = xs => null\n'
const runner = `import { readFileSync, writeFileSync, existsSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
import { solve } from './solve.mjs'
const { id, values, expected } = JSON.parse(readFileSync('input.json', 'utf8'))
const report = (phase, actual) => writeFileSync('report.json', JSON.stringify({ id, phase, expected, actual }))
if (process.argv[2] === 'candidate') {
  writeFileSync('ready', id)
  while (!existsSync('start')) await sleep(25)
  if (readFileSync('start','utf8') !== id) process.exit(3)
}
report('running')
const actual = await solve(values)
report(actual === expected ? 'passed' : 'failed', actual)
process.exitCode = actual === expected ? 0 : 1
`
const records = input.map(({ id, tenant, exit }) => ({ id, tenant, expectedExit: exit }))
const report = {
  timeUTC: new Date().toISOString(), template: 'base', unit: 'ms',
  imageSHA256: readFileSync('.cache/image', 'utf8').trim(),
  projectSHA256: hash(base + runner), tasks: records, failures: [],
}
const boxes = []
const cwd = '/home/user/project'
const fields = ['sessions', 'active', 'cpuCount', 'memoryMB', 'diskSizeMB', 'snapshots', 'concurrency']
const quota = () => Promise.all(users.map(async u => {
  const usage = await u.quota()
  return Object.fromEntries(fields.map(k => [k, usage[k]]))
}))

// 等所有并发分支结束再清理，避免失败发生后仍有创建请求落地。
async function batch(fn) {
  const outcomes = await Promise.allSettled(input.map((spec, i) => fn(spec, records[i], i)))
  const failure = outcomes.find(item => item.status === 'rejected')
  if (failure) throw failure.reason
}
async function exitOf(op) {
  try { return (await op).exitCode }
  catch (e) { if (e instanceof CommandExitError) return e.exitCode; throw e }
}
function failure(stage, e) {
  report.failures.push({ stage, error: e.name, status: e.status, line: e.stack?.match(/scenarios\.mjs:(\d+)/)?.[1] })
}

async function prepare(spec, row, i) {
  const owner = users[spec.tenant]
  const [box, ms] = await timed(() => Sandbox.create('base', {
    ...owner.opts, timeoutMs: 180_000, metadata: { task: spec.id },
  }))
  boxes[i] = box
  row.createMs = ms
  row.environment = hash(box.sandboxId).slice(0, 12)
  const { actual } = await owner.ui('sandboxes/' + box.sandboxId)
  row.shape = { cpu: actual.cpuCount, memoryMB: actual.memoryMB, diskMB: actual.diskSizeMB }
  await assert.rejects(users[1 - spec.tenant].api('/sandboxes/' + box.sandboxId), { status: 404 })
  row.crossTenantDenied = true
  await box.files.makeDir(cwd)
  const payload = JSON.stringify({ id: spec.id, values: spec.values, expected: spec.expected })
  row.inputSHA256 = hash(payload)
  await box.files.write('project/input.json', payload)
  await box.files.write('project/check.mjs', runner)
  await box.files.write('project/solve.mjs', base)
  row.baselineExit = await exitOf(box.commands.run('node check.mjs baseline', { cwd }))
  assert.equal(row.baselineExit, 1)
  assert.equal(JSON.parse(await box.files.read('project/report.json')).phase, 'failed')
  await box.commands.run('cp solve.mjs original.mjs', { cwd })
  const candidate = 'export const solve = xs => ' + spec.answer + '\n'
  await box.files.write('project/solve.mjs', candidate)
  await box.commands.run('diff -u original.mjs solve.mjs > candidate.patch; test "$?" = 1', { cwd })
  row.candidateSHA256 = hash(candidate)
}

async function start(spec, row, i) {
  // 先断开 SDK 读流，执行期限仍由 Guest 执行。之后用独立的读取期限取真实退出码。
  row.deadlineMs = spec.exit === 124 ? 6500 : 20000
  const h = await boxes[i].commands.run('node check.mjs candidate', {
    cwd, background: true, timeoutMs: row.deadlineMs,
  })
  row.pid = h.pid
  await h.disconnect()
  await until(() => boxes[i].files.exists('project/ready'), '任务就绪', 5)
  assert.equal(await boxes[i].files.read('project/ready'), spec.id)
}
async function finish(spec, row, i) {
  const box = boxes[i]
  const started = performance.now()
  await box.files.write('project/start', spec.id)
  const handle = await box.commands.connect(row.pid, { timeoutMs: 20000 })
  row.exitCode = await exitOf(handle.wait())
  row.afterReleaseMs = Math.round(performance.now() - started)
  row.result = JSON.parse(await box.files.read('project/report.json'))
  row.patch = await box.files.read('project/candidate.patch')
  assert.equal(hash(await box.files.read('project/solve.mjs')), row.candidateSHA256)
  assert.equal(hash(await box.files.read('project/input.json')), row.inputSHA256)
  assert.ok(row.patch.includes('-' + base) && row.patch.includes('+export const solve = xs => ' + spec.answer))
  assert.equal(row.exitCode, spec.exit)
  assert.equal(row.result.id, spec.id)
  row.outcome = { 0: 'passed', 1: 'failed', 124: 'timeout' }[row.exitCode]
  // 强制超时时 runner 不可能生成成功终帧，保留被中断前的原始报告和 Guest 退出证据。
  assert.equal(row.result.phase, row.exitCode === 124 ? 'running' : row.outcome)
  if (row.exitCode !== 124) assert.equal(row.result.actual, row.exitCode === 0 ? spec.expected : 3)
  assert.ok(!(await box.commands.list()).some(item => item.pid === row.pid))
}

let stage = 'prepare'
try {
  report.before = await quota()
  await batch(prepare)
  assert.equal(new Set(records.map(r => r.environment)).size, input.length)
  stage = 'concurrent'
  await batch(start)
  await batch(async (_, row, i) => {
    assert.ok((await boxes[i].commands.list()).some(p => p.pid === row.pid))
  })
  report.active = await quota()
  assert.deepEqual(report.active.map((u, i) => u.active - report.before[i].active), [2, 1])
  report.concurrent = 3
  stage = 'collect'
  await batch(finish)
} catch (e) {
  failure(stage, e)
} finally {
  try {
    await batch(async (spec, row, i) => {
      const box = boxes[i]
      if (!box) return
      const owner = users[spec.tenant]
      await owner.remove(box.sandboxId)
      const { states, usage } = await owner.ui('monitor?sid=' + box.sandboxId)
      row.usage = usage
      row.reclaimed = states.total === 0 && states.active === 0
      assert.ok(row.reclaimed && usage.seconds > 0)
      // 同一任务始终使用创建时的规格，累计用量应与实测运行时长成比例。
      assert.ok(Math.abs(usage.cpuSeconds / usage.seconds - row.shape.cpu) < .001)
      assert.ok(Math.abs(usage.memoryGiBSeconds / usage.seconds - row.shape.memoryMB / 1024) < .001)
      assert.ok(Math.abs(usage.diskGiBSeconds / usage.seconds - row.shape.diskMB / 1024) < .001)
    })
    await until(async () => {
      report.after = await quota()
      return JSON.stringify(report.after) === JSON.stringify(report.before)
    }, '批量任务的资源归还', 8)
  } catch (e) { failure('cleanup', e) }
  for (const user of users) await user.logout().catch(e => failure('logout', e))
  report.ok = !report.failures.length
  save('scenarios', report)
}
if (!report.ok) console.error('FAIL scenarios', report.failures)
else console.log('PASS 三份独立任务同时运行，分别取回通过、失败、超时的补丁与结果，两租户计量和回收已核验')
process.exit(report.ok ? 0 : 1)
