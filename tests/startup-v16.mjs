// SAMPLES=100 bash tests/accept.sh startup-v16
import { randomUUID } from 'node:crypto'
import { readFileSync } from 'node:fs'
import os from 'node:os'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, until } from './runtime.mjs'

const rounds = Number(process.env.SAMPLES || 10)
assert(Number.isSafeInteger(rounds) && rounds > 0)
assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const startedUTC = new Date().toISOString()
const user = await client()
const opts = { ...user.opts, timeoutMs:300000, requestTimeoutMs:180000 }
const template = await user.ui('templates', { name:'startup-v16', cpuCount:0.5 })
const pool = 'templates/'+template.id+'/prewarm'
const samples = [], cleanupErrors = []
const targets = { image:250, warm:80, fork:300, pause:80, resume:250,
  lightPause:15, lightResume:80 }
const info = box => user.api('/sandboxes/'+box.sandboxId)
const create = () => Sandbox.create(template.id, opts)
const errorInfo = e => ({ type:e.name, status:e.status, code:e.code })

async function sample(round, group) {
  const row = { round, group }
  samples.push(row)
  const marker = randomUUID()
  const write = 'printf '+marker+' > startup-proof && cat startup-proof'
  const read = 'cat startup-proof'
  let source, box, prepared, stage = 'prepare'
  const light = group === 'lightPause'
  try {
    if (group === 'warm') {
      // 一次性领取，预热准备不计时。用实例 ID 和实际启动层排除误命中。
      await user.ui(pool, { minIdle:0, maxIdle:1, ttlSeconds:60 })
      await until(async()=> (await user.ui(pool)).idle===1, '预热就绪')
      prepared = (await user.ui('events?template='+template.id+'&action=prewarm_ready'))[0].sid
    } else if (group !== 'image') {
      source = await create()
      assert.equal((await source.commands.run(write)).stdout, marker)
    }
    let current = row
    let start = performance.now()
    const elapsed = () => Math.round((performance.now()-start)*100)/100
    stage = group
    if (group === 'fork') {
      const [child] = await source.fork({ count:1, timeoutMs:300000, requestTimeoutMs:180000 })
      if (child instanceof Error) throw child
      box = child
      assert.notEqual(box.sandboxId, source.sandboxId)
    } else if (group === 'image' || group === 'warm') {
      box = await create()
    } else {
      if (light) await user.api('/sandboxes/'+source.sandboxId+'/pause',{mode:'light'})
      else assert.equal(await source.pause({requestTimeoutMs:180000}), true)
      row.apiMs = elapsed()
      // 暂停没有首命令。另计实际读到暂停状态的时间，避免将接收请求当成完成。
      stage = 'pauseState'
      const state = await info(source)
      if (light) {
        assert.equal(state.state,'running')
        assert.equal(state.sleepMode,'light')
      } else {
        assert.equal(state.state,'paused')
        assert.equal(state.pauseMode,'full')
        assert(state.snapshotBytes > 0)
      }
      row.resultMs = elapsed()
      current = { round, group:light ? 'lightResume' : 'resume' }
      samples.push(current)
      stage = current.group
      start = performance.now()
      box = await Sandbox.connect(source.sandboxId,opts)
    }
    current.apiMs = elapsed()
    stage = 'firstCommand'
    const result = await box.commands.run(source ? read : write)
    assert.equal(result.exitCode,0)
    assert.equal(result.stdout,marker)
    const resultMs = elapsed()
    stage = 'verify'
    if (!source) {
      current.layer = (await info(box)).startup.layer
      assert.equal(current.layer,group)
      if (prepared) assert.equal(box.sandboxId,prepared)
    } else if (group === 'fork') {
      await box.files.write('startup-proof','child')
      assert.equal(await source.files.read('startup-proof'),marker)
    } else {
      assert.equal(box.sandboxId,source.sandboxId)
      assert(!(await info(box)).sleepMode)
    }
    current.resultMs = resultMs
  } catch (error) {
    // 不记录 SDK 原始异常，避免请求头进入报告。暂停失败时恢复计为未执行。
    samples.at(-1).failure = { stage, ...errorInfo(error) }
    process.exitCode = 1
  } finally {
    for (const id of new Set([box?.sandboxId,source?.sandboxId].filter(Boolean))) {
      try { await user.remove(id) }
      catch (error) { cleanupErrors.push({round,group,...errorInfo(error)}); process.exitCode = 1 }
    }
  }
}

function ranks(rows, key) {
  const values = rows.map(r=>r[key]).sort((a,b)=>a-b)
  const at = p => values[Math.ceil(values.length*p)-1] ?? null
  return { p50:at(.5), p95:at(.95), p99:at(.99) }
}
const summary = {}
for (let round=1; round<=rounds; round++) {
  for (const group of ['image','warm','fork','pause','lightPause']) await sample(round,group)
  console.log('startup-v16',round,'/',rounds, samples.filter(r=>r.round===round && r.failure))
}
for (const [group,target] of Object.entries(targets)) {
  const rows = samples.filter(r=>r.group===group)
  const ok = rows.filter(r=>!r.failure)
  const resultMs = ranks(ok,'resultMs')
  summary[group] = { success:ok.length, failed:rows.length-ok.length, skipped:rounds-rows.length,
    apiMs:ranks(ok,'apiMs'), resultMs, targetMs:{p50:target},
    withinTarget:ok.length===rounds && resultMs.p50<=target }
}
summary.warm.apiTargetP50Ms = 20
summary.warm.apiWithinTarget = summary.warm.success===rounds && summary.warm.apiMs.p50<=20
save('startup-v16',{startedUTC, rounds, concurrency:1, runtime:'local gVisor',
  host:{cpu:os.cpus()[0]?.model, logicalCPUs:os.cpus().length, memoryBytes:os.totalmem(), kernel:os.release()},
  node:process.version, sdk:JSON.parse(readFileSync(new URL('./node_modules/@e2b/code-interpreter/package.json',import.meta.url))).version,
  image:readFileSync('.cache/image','utf8').trim(), template:template.id,
  method:'Nearest rank on successful samples only. apiMs to SDK return, resultMs through verified first command. Local image cached, one-shot warm, single live fork. Pause through state GET (full checkpoint via SDK or light freeze via REST), resume via SDK connect. File continuity only. Targets apply to resultMs; under 100 samples p99 is max.',
  summary, cleanupErrors, samples})
console.log(JSON.stringify(summary,null,2))
await user.logout()
