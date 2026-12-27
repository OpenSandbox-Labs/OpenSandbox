// 默认验证四个实例的背压。高并发档遵守单实例四请求上限，使用独立配额和 26 个小规格实例。
import { randomUUID } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { reserveSlots } from './cost-node.mjs'
import { assert, client, save } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const users = await Promise.all(['demo','other'].map(client))
const admin = await client('admin')
const slots = []
const report = { startedUTC:new Date().toISOString(), tenants:2, instances:4, levels:[] }
async function run(index) {
  const {user,box} = slots[index % slots.length]
  const marker = randomUUID()
  const start = performance.now()
  let status
  try {
    const result = await user.ui('sandboxes/'+box.sandboxId+'/tool',{type:'shell',code:'printf '+marker})
    assert.equal(result.exitCode,0)
    assert.equal(Buffer.from(result.stdout,'base64').toString(),marker)
    status = 200
  } catch (e) { status = e.status || e.name }
  return {index,status,ms:Math.round((performance.now()-start)*100)/100}
}
try {
  report.provisioned=process.env.BURST_PROVISION==='1'
  report.instances=report.provisioned?26:4
  await reserveSlots(admin,report.instances)
  for(const user of users){
    let template='base'
    if(report.provisioned){
      const {limits}=await user.ui('quota')
      for(const [metric,target] of Object.entries({concurrency:60,active:13,sessions:13,cpuCount:4,memoryMB:2496,diskSizeMB:832})){
        if(limits[metric]>=target)continue
        const application=await user.ui('applications',{metric,target,reason:'独立并发验证'})
        await admin.ui('applications/'+application.id,{status:'approved',review:'一次性测试空间'})
      }
      template=(await user.ui('templates',{name:'burst',cpuCount:0.25,memoryMB:192,diskSizeMB:64})).id
    }
    for(let i=0;i<report.instances/2;i++)
      slots.push({user,box:await Sandbox.create(template,{...user.opts,timeoutMs:300000})})
  }
  for (const count of [10,50,100]) {
    const samples = await Promise.all(Array.from({length:count},(_,i)=>run(i)))
    const times = samples.filter(s=>s.status===200).map(s=>s.ms).sort((a,b)=>a-b)
    const rank = q=>times[Math.ceil(q*times.length)-1] ?? null
    const rejected429 = samples.filter(s=>s.status===429).length
    const level = {count,success:times.length,rejected429,errors:count-times.length-rejected429,
      p50:rank(.5),p95:rank(.95),p99:rank(.99)}
    console.log(level)
    report.levels.push({...level,samples})
    save('startup-burst',report)
    // 限流不算成功；校验没有串流或服务异常，并在每个档位结束后验证服务恢复。
    assert.equal(level.errors,0)
    assert.ok(level.success>0)
    if(report.provisioned) assert.equal(level.success,count)
    for (let i=0;i<slots.length;i++) assert.equal((await run(i)).status,200)
  }
} finally {
  const results = []
  for(const {user,box} of slots) results.push(...await Promise.allSettled([user.remove(box.sandboxId)]))
  await Promise.all([...users,admin].map(u=>u.logout()))
  assert.ok(results.every(r=>r.status==='fulfilled'))
}
