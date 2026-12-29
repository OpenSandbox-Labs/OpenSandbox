// 只在专用测试池中调整实时策略，并等 Worker 回报生效。独占一份大包，避免将并发流量算成回填。
import {assert,client,until} from '../runtime.mjs'
import {setTimeout as delay} from 'node:timers/promises'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
const [id,mbps]=process.argv.slice(2)
assert.ok(id&&Number.isInteger(+mbps)&&mbps>0)
const admin=await client('admin')
const report=()=>admin.ui('distribution')
const node=r=>r.nodes.find(n=>n.id===id)
async function sample(percent){
  await until(async()=>node(await report()).effective.backgroundPercent===percent,'池策略下发')
  await delay(2000)
  const start=node(await report())
  assert.equal(start.stats.queue,1)
  await delay(14500)
  const end=node(await report())
  assert.equal(end.stats.queue,1)
  assert.equal(end.effective.backgroundPercent,percent)
  const bytes=end.stats.downloadBytes-start.stats.downloadBytes
  const seconds=end.updated-start.updated
  assert.ok(bytes>0&&seconds>0)
  const rate=Math.round(8*bytes/seconds/1e6)
  console.log(JSON.stringify({percent,bytes,seconds,mbps:rate}))
  return rate
}
try{
  const initial=await report(),pool=initial.pools.find(p=>p.id===node(initial).pool)
  assert.equal(pool.policy.backgroundPercent,30)
  const set=policy=>admin.ui('distribution/pools/'+pool.id,policy,'PUT')
  const normal=await sample(30)
  try{
    await set({...pool.policy,backgroundPercent:1})
    const limited=await sample(1)
    // 统计窗口截在心跳边界，允许少量在途数据。
    assert.ok(limited<normal/2&&limited<mbps*0.014)
  }finally{
    await set(pool.policy)
    await until(async()=>node(await report()).effective.backgroundPercent===30,'恢复原策略')
  }
  console.log('PASS 池级后台限速动态生效并恢复')
}finally{
  await admin.logout()
}
