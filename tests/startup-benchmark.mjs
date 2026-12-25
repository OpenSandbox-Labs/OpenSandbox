import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import os from 'node:os'
import { Sandbox } from '@e2b/code-interpreter'

const count = Number(process.env.SAMPLES || 10)
const concurrency = Number(process.env.CONCURRENCY || 1)
const template = process.env.TEMPLATE || 'base'
const apiUrl = process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789'
const apiKey = process.env.E2B_API_KEY
assert(apiKey, 'Set E2B_API_KEY')
assert(Number.isSafeInteger(count) && count > 0, 'Invalid SAMPLES')
assert(Number.isSafeInteger(concurrency) && concurrency > 0 && concurrency <= count, 'Invalid CONCURRENCY')
const opts = { apiUrl, sandboxUrl: apiUrl, apiKey, timeoutMs: 300000, requestTimeoutMs: 180000 }
const now = () => performance.now()
const rows = []
async function run(index) {
  const marker = randomUUID()
  const row = { index, ms: {}, cleanupErrors: [] }
  rows.push(row)
  let box, child, stage
  async function measure(name, fn) {
    stage = name
    const start = now()
    const value = await fn()
    row.ms[name] = now() - start
    return value
  }
  try {
    const start = now()
    box = await measure('create', () => Sandbox.create(template, opts))
    await measure('firstCommand', async () => {
      const result = await box.commands.run('printf ' + marker + ' > startup-proof && cat startup-proof')
      assert.equal(result.stdout, marker)
    })
    row.ms.createToResult = now() - start
    await measure('pause', async () => assert.equal(await box.pause({ requestTimeoutMs: 180000 }), true))
    box = await measure('resume', () => Sandbox.connect(box.sandboxId, opts))
    const verify = async target => assert.equal((await target.commands.run('cat startup-proof')).stdout, marker)
    await measure('resumeCheck', () => verify(box))
    await measure('fork', async () => {
      const [branch] = await box.fork({ count: 1, timeoutMs: 300000, requestTimeoutMs: 180000 })
      if (branch instanceof Error) throw branch
      assert(branch && branch.sandboxId !== box.sandboxId)
      child = branch
    })
    await measure('forkCheck', () => verify(child))
  } catch (error) {
    // 不输出 SDK 原始异常，避免将请求头或内部地址写入公开报告。
    row.failure = { stage, type: error.name, status: error.status }
  } finally {
    for (const target of [child, box]) {
      if (!target) continue
      try {
        if (await target.kill() === false) row.cleanupErrors.push(target.sandboxId)
      } catch {
        row.cleanupErrors.push(target.sandboxId)
      }
    }
  }
}

// 采样范围是运行脚本的整台机器，远程压测时无法代表服务端消耗。
const cpu = () => os.cpus().reduce((sum, { times }) =>
  sum + times.user + times.nice + times.sys + times.irq, 0)
const used = () => os.totalmem() - os.freemem()
const memoryStart = used()
let peak = memoryStart
const sample = () => { peak = Math.max(peak, used()) }
const timer = setInterval(sample, 250)
const startedUTC = new Date().toISOString()
const cpuStart = cpu()
const start = now()
let next = 0
await Promise.all(Array.from({ length: concurrency }, async () => {
  while (next < count) await run(next++)
}))
const elapsedMs = now() - start
const busyCores = (cpu() - cpuStart) / elapsedMs
clearInterval(timer)
sample()
const completed = rows.filter(row => !row.failure && !row.cleanupErrors.length).length
const latencyMs = {}
for (const name of new Set(rows.flatMap(row => Object.keys(row.ms)))) {
  const values = rows.map(row => row.ms[name]).filter(Number.isFinite).sort((a, b) => a - b)
  const percentile = q => values[Math.ceil(values.length * q) - 1]
  latencyMs[name] = { n: values.length, p50: percentile(.5), p95: percentile(.95), p99: percentile(.99) }
}
console.log(JSON.stringify({
  startedUTC, template, count, concurrency, completed, elapsedMs,
  cyclesPerSecond: completed * 1000 / elapsedMs, latencyMs,
  clientHost: { node: process.version, platform: os.platform(), arch: os.arch(),
    logicalCPUs: os.cpus().length, busyCores, memoryStart, peakUsedBytes: peak, totalBytes: os.totalmem() },
  rows
}, null, 2))
if (completed !== count) process.exitCode = 1
