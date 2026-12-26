// 在原生 gVisor 的隔离验收空间核对实际 cgroup 和共享配额，预热池只备一台且不补货。
import { randomUUID } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { assert, client, save, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const user = await client()
const baseline = await user.quota()
const min = {cpuCount:.5,memoryMB:512}, max = {cpuCount:1,memoryMB:1024}
const autoscaling = {min,max}
const template = await user.ui('templates',{name:'elastic-'+randomUUID().slice(0,8),...min})
const path = 'templates/'+template.id, warm = path+'/prewarm'
const slots = new Set()
const report = {autoscaling,passed:false}
function actual(sid) {
  const read = name=>readFileSync('/sys/fs/cgroup/'+sid+'/'+name,'utf8').trim()
  const [quota,period] = read('cpu.max').split(' ').map(Number)
  return {cpuCount:quota/period,memoryMB:Number(read('memory.max'))/1048576}
}
async function reserved(n) {
  const q = await user.quota()
  const delta = Object.fromEntries(['sessions','active','cpuCount','memoryMB','diskSizeMB'].map(k=>[k,q[k]-baseline[k]]))
  assert.deepEqual(delta,{sessions:n,active:n,cpuCount:max.cpuCount*n,memoryMB:max.memoryMB*n,diskSizeMB:64*n})
  return delta
}
async function create(policy,key=randomUUID()) {
  const result = await user.api('/sandboxes',{templateID:template.id,autoscaling:policy,timeout:300,idleSeconds:300},
    'POST',{'idempotency-key':key})
  slots.add(result.sandboxID)
  return result
}
try {
  const rule = {minIdle:0,maxIdle:1,ttlSeconds:180,autoscaling}
  const ready = await user.ui(warm,rule)
  assert.deepEqual(ready.rule.autoscaling,autoscaling)
  assert.equal(ready.idle,1)
  await assert.rejects(user.ui(warm,{...rule,autoscaling:{min,max:min}}),e=>e.status===400)
  assert.equal((await user.ui(warm)).rule.id,ready.rule.id)
  const sid = (await user.ui('events?template='+template.id+'&action=prewarm_ready'))[0].sid
  report.before = await reserved(1)
  // 初始规格相同，但固定规格或不同上限都不能借用这个槽位。
  for (const policy of [undefined,{min,max:{...max,memoryMB:768}}]) {
    const cold = await create(policy)
    assert.equal(cold.startup.layer,'image')
    assert.notEqual(cold.sandboxID,sid)
    await user.remove(cold.sandboxID)
    slots.delete(cold.sandboxID)
    assert.equal((await user.ui(warm)).idle,1)
  }
  report.idle = actual(sid)
  assert.deepEqual(report.idle,min)
  const key = randomUUID()
  // 调度暂停必须在领取时重新判定。失败不能消费空位、写入幂等结果或重复计费。
  const admin = await client('admin')
  const mode = mode=>admin.ui('pools/pool-local',{mode,reason:'预热领取准入验收'},'PATCH')
  const beforeClaim = await user.quota()
  try {
    await mode('paused')
    await assert.rejects(create(autoscaling,key),e=>e.status===503)
    assert.equal((await user.ui(warm)).idle,1)
    await reserved(1)
  } finally {
    await mode('ready')
    await admin.logout()
  }
  const claims = await Promise.all([create(autoscaling,key),create(autoscaling,key)])
  for (const claim of claims) {
    assert.equal(claim.sandboxID,sid)
    assert.equal(claim.startup.layer,'warm')
    assert.deepEqual(claim.autoscaling,autoscaling)
  }
  const status = await user.ui(warm)
  assert.equal(status.idle,0)
  assert.equal(status.hits,1)
  report.hits = status.hits
  report.claimed = await reserved(1)
  // 滚动窗口允许旧记录过期，领取本身不能增加本分钟新建核数。
  assert.ok((await user.quota()).coresPerMinute <= beforeClaim.coresPerMinute)
  report.pausedPoolRejected = true
  await user.ui('sandboxes/'+sid+'/tool',{type:'background',code:'while :; do :; done'})
  report.loaded = await until(async()=>{
    const shape = actual(sid)
    const row = await user.api('/sandboxes/'+sid)
    return shape.cpuCount===max.cpuCount && row.cpuCount===max.cpuCount && shape
  },'领取后 CPU 自动扩容',90)
  await reserved(1)
} finally {
  try {
    for (const sid of slots) await user.remove(sid)
    await user.ui(path,undefined,'DELETE')
    report.after = await reserved(0)
  } finally {
    await user.logout()
  }
}
report.passed = true
save('warm-elastic',report)
console.log('PASS 弹性预热上限预留、不同策略隔离、并发幂等领取、真实 CPU 扩容及配额回收',report)
