// 固定并发闭环。只读列表和依赖就绪探测，故障演练只复用隔离命名空间脚本。
import assert from 'node:assert/strict'
import { promisify } from 'node:util'
import { execFile } from 'node:child_process'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { mkdirSync, writeFileSync, renameSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const env = process.env
const run = promisify(execFile)
const cluster = env.ENDURANCE_FAILOVER === '1'
const ns = env.OPENSANDBOX_K8S_NAMESPACE
function integer(name, fallback, min, max) {
  const n = Number(env[name] ?? fallback)
  assert.ok(Number.isSafeInteger(n) && n >= min && n <= max, name)
  return n
}
const seconds = integer('ENDURANCE_SECONDS', 3600, cluster ? 900 : 1, 604800)
const concurrency = integer('ENDURANCE_CLIENTS', 4, 1, cluster ? 8 : 128)
const interval = integer('ENDURANCE_INTERVAL_MS', cluster ? 1000 : 100, cluster ? 500 : 10, 60000)
const goal = integer('ENDURANCE_MIN_BPS', 9990, 0, 10000)
const deadline = 8000
const healthy = x => x.status === 'ready' && x.postgres === 'up' && x.redis === 'up' && x.workers > 0
let probe
if (cluster) {
  assert.match(ns || '', /^os-ha-test-[a-z0-9]+$/)
  assert.equal(env.CONFIRM_FAILOVER, ns)
  // 探测目标与删 Pod 的命名空间严格一致，不经外部 URL，不使用业务密钥。
  const path = '/api/v1/namespaces/' + ns + '/services/http:opensandbox-api:http/proxy/readyz'
  probe = async () => {
    const {stdout} = await run('kubectl', ['get', '--raw', path], {timeout: deadline})
    return healthy(JSON.parse(stdout)) ? 'ok' : 'unready'
  }
} else {
  assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
  const { root } = await import('./runtime.mjs')
  const state = env.OPENSANDBOX_STATE || '.state'
  const marker = readFileSync(join(state, 'runs', env.OPENSANDBOX_NAMESPACE, 'api-' + new URL(root).port + '.instance'), 'utf8').trim()
  const ready = await fetch(root + '/readyz', {redirect:'error', signal:AbortSignal.timeout(deadline)})
  const data = await ready.json()
  assert.ok(ready.ok && marker && marker === data.instance && healthy(data))
  const key = readFileSync(join(state, 'demo.key'), 'utf8').trim()
  probe = async op => {
    const list = op === 'list'
    const response = await fetch(root + (list ? '/v2/sandboxes' : '/readyz'), {
      headers:list ? {'x-api-key':key} : {}, redirect:'error', signal:AbortSignal.timeout(deadline)
    })
    if (!response.ok) { await response.body?.cancel(); return 'http' + response.status }
    const body = await response.json()
    return (list ? Array.isArray(body) : healthy(body) && body.instance === marker) ? 'ok' : 'invalid'
  }
}
assert.equal(await probe('ready'), 'ok')
const directory = env.OPENSANDBOX_REPORT_DIR || '.cache'
mkdirSync(directory, {recursive:true})
const file = join(directory, 'endurance-' + Date.now() + '-' + process.pid + '.json')
const start = performance.now()
const elapsed = () => Math.round(performance.now() - start)
const startedUTC = new Date().toISOString()
const series = new Map()
const fault = {enabled:cluster}
let phase = cluster ? 'before' : 'steady'
let stopped = false
process.on('SIGINT', () => { stopped = true })
function record(label, outcome, ms) {
  // 毫秒直方图按超时上限封顶，内存不随请求数量增长。失败单列，避免稀释成功分位数。
  if (!series.has(label)) series.set(label, {count:0, outcomes:{}, bins:new Uint32Array(deadline+1), maxMs:0})
  const s = series.get(label)
  s.count++
  s.outcomes[outcome] = (s.outcomes[outcome] || 0) + 1
  if (outcome === 'ok') {
    s.bins[Math.min(ms, deadline)]++
    s.maxMs = Math.max(ms,s.maxMs)
  }
}
function summary(s) {
  const success = s.outcomes.ok || 0
  function percentile(p) {
    if (!success) return null
    let left = Math.ceil(success*p/100)
    return s.bins.findIndex(n => (left -= n) <= 0)
  }
  return {requests:s.count, outcomes:s.outcomes, availability:success/s.count,
    p50Ms:percentile(50), p95Ms:percentile(95), p99Ms:percentile(99), maxMs:success ? s.maxMs : null}
}
function save(complete=false) {
  const metrics = Object.fromEntries([...series].map(([key,s]) => [key, summary(s)]))
  const durationMs = elapsed()
  const passed = complete && !stopped && (!cluster || (fault.passed && metrics['after.ready'])) &&
    metrics.all?.availability*10000 >= goal
  const report = {startedUTC, durationMs, seconds, concurrency, interval, deadline, goal, node:process.version,
    complete, stopped, passed:Boolean(passed), fault, metrics, requestsPerSecond:(metrics.all?.requests||0)*1000/Math.max(1,durationMs)}
  writeFileSync(file+'.tmp', JSON.stringify(report,null,2)+'\n', {mode:0o600})
  renameSync(file+'.tmp',file)
  return report
}
async function lane(i) {
  while (!stopped && elapsed()<seconds*1000) {
    const op = cluster || i++%2===0 ? 'ready' : 'list'
    const label = phase+'.'+op
    const at = performance.now()
    let outcome
    try { outcome = await probe(op) }
    catch (e) { outcome = e.name==='TimeoutError' || e.killed ? 'timeout' : 'transport' }
    const ms = Math.round(performance.now()-at)
    record('all',outcome,ms)
    record(label,outcome,ms)
    await sleep(Math.min(interval, Math.max(0,seconds*1000-elapsed())))
  }
}
async function inject() {
  if (!cluster) return
  while (!stopped && elapsed()<seconds*250) await sleep(500)
  if (stopped) return
  phase='failover'
  fault.startMs=elapsed()
  try {
    await run('bash',[fileURLToPath(new URL('./ha-cluster.sh',import.meta.url)),'failover'],{timeout:600000})
    fault.passed=true
  } catch { fault.passed=false }
  fault.endMs=elapsed()
  phase='after'
}
const timer = setInterval(save,30000)
await Promise.all([inject(), ...Array.from({length:concurrency}, (_,i)=>lane(i))])
clearInterval(timer)
const report=save(!stopped)
console.log(file, JSON.stringify(report.metrics.all))
if (!report.passed) process.exitCode=1
