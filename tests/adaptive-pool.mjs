// 空池收到两次创建后扩到上限，窗口过期只回收空位。手动调整覆盖动态策略。
import { randomBytes } from 'node:crypto'
import { assert, client, until } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client(), baseline=await owner.quota()
const template=await owner.ui('templates',{name:'adaptive-'+randomBytes(5).toString('hex'),cpuCount:0.5})
const path='templates/'+template.id, warm=path+'/prewarm', ids=[]
async function wait(n){
  return until(async()=>{
    const status=await owner.ui(warm)
    assert.ok(status.idle+status.starting<=2)
    return status.rule.replicas===n&&status.idle===n&&!status.starting&&status
  },'按需补池 '+n,45)
}
try {
  const initial=await owner.ui(warm,{minIdle:0,maxIdle:2,demandWindowSeconds:20,ttlSeconds:180})
  assert.equal(initial.idle,0)
  for(let i=0;i<2;i++)ids.push((await owner.api('/sandboxes',{templateID:template.id,timeout:180})).sandboxID)
  await owner.remove(ids.pop())
  await owner.remove(ids.pop())
  await wait(2)
  ids.push((await owner.api("/sandboxes",{templateID:template.id,timeout:180})).sandboxID)
  const {rule}=await wait(0)
  for(const id of ids)assert.equal((await owner.api('/sandboxes/'+id)).state,'running')
  const manual=await owner.ui(warm+'/scale',{expectedRule:rule.id,expectedRevision:rule.revision,replicas:0})
  assert.equal(manual.rule.demandWindowSeconds,undefined)
  console.log('PASS 创建量触发 0→2→0、在用实例保留、手动覆盖')
} finally {
  await Promise.all(ids.map(id=>owner.remove(id)))
  await owner.ui(path,undefined,'DELETE')
  await until(async()=> (await owner.quota()).active===baseline.active,'配额回收',90)
  await owner.logout()
}
