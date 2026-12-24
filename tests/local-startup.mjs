// 同一模板轮换三条路径。预热准备、快照制作和运行时核验均在 SDK 计时窗口外。
import { execFileSync } from 'node:child_process'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, until } from './runtime.mjs'

const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_NODE: node='node-local' } = process.env
assert.match(ns, /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const runsc = join(state, 'runs', ns, 'worker', node, 'runsc')
const user = await client()
const template = await user.ui('templates', { name:'startup-test', cpuCount:0.5 })
const warm = 'templates/'+template.id+'/prewarm'
const seed = await Sandbox.create(template.id, user.opts)
await seed.commands.run('echo branch > startup-proof')
const { snapshotId } = await seed.createSnapshot({ name:'startup-snapshot:v1', mode:'filesystem' })
await seed.kill()
assert.equal((await user.api('/snapshots/'+snapshotId)).mode, 'filesystem')
const samples = []
async function sample(round, layer) {
  let prepared
  if (layer === 'warm') {
    // 单次预热，领取后不补货，防止后续镜像组意外命中。
    await user.ui(warm, { minIdle:0, maxIdle:1, ttlSeconds:60 })
    await until(async()=> (await user.ui(warm)).idle===1, '单次预热就绪')
    prepared = (await user.ui('events?template='+template.id+'&action=prewarm_ready'))[0].sid
  }
  const start = performance.now()
  const elapsed = () => Math.round((performance.now()-start)*10)/10
  const box = await Sandbox.create(layer==='snapshot' ? snapshotId : template.id, user.opts)
  const createMs = elapsed()
  try {
    let stdoutMs
    const result = await box.commands.run('printf ready', {
      onStdout: chunk => { if (chunk.length) stdoutMs ??= elapsed() }
    })
    assert.equal(result.stdout,'ready')
    assert.ok(stdoutMs >= createMs)
    const info = await user.api('/sandboxes/'+box.sandboxId)
    assert.equal(info.startup.layer,layer)
    const runtime = JSON.parse(execFileSync('.cache/runsc',['--root='+runsc,'state',box.sandboxId]))
    assert.equal(runtime.status,'running')
    if (layer==='warm') assert.equal(box.sandboxId,prepared)
    if (layer==='snapshot') assert.equal((await box.commands.run('cat startup-proof')).stdout,'branch\n')
    samples.push({round,layer,createMs,stdoutMs})
  } finally {
    await box.kill()
  }
}
const layers = ['image','warm','snapshot']
for (let round=1;round<=12;round++) {
  for (const layer of layers) await sample(round,layer)
  console.log('PASS local startup',round)
}
await Sandbox.deleteSnapshot(snapshotId,user.opts)
const summary = {}
for (const layer of layers) {
  summary[layer] = {}
  for (const metric of ['createMs','stdoutMs']) {
    const values = samples.filter(s=>s.layer===layer).map(s=>s[metric]).sort((a,b)=>a-b)
    const rank = p => values[Math.ceil(values.length*p)-1]
    summary[layer][metric] = {p50:rank(.5),p95:rank(.95)}
  }
}
save('local-startup',{timeUTC:new Date().toISOString(),runtime:'local gVisor',sdk:'@e2b/code-interpreter',
  method:'12 serial rounds, nearest rank, SDK create start to resolve and first nonempty stdout callback; prepared image, one-shot warm or filesystem snapshot',
  checks:['startup.layer','runsc running','warm instance identity','snapshot file contents'],summary,samples})
console.log(summary)
