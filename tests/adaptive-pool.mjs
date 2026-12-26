// 空池收到两次创建后扩到上限，窗口过期只回收空位。手动调整覆盖动态策略。
import { readFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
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
  const history=[...ids]
  await owner.remove(ids.pop())
  await owner.remove(ids.pop())
  await wait(2)
  ids.push((await owner.api("/sandboxes",{templateID:template.id,timeout:180})).sandboxID)
  const {rule}=await wait(0)
  for(const id of ids)assert.equal((await owner.api('/sandboxes/'+id)).state,'running')
  const manual=await owner.ui(warm+'/scale',{expectedRule:rule.id,expectedRevision:rule.revision,replicas:0})
  assert.equal(manual.rule.demandWindowSeconds,undefined)
  // 只回拨临时库中三条已删除的交付记录，模拟前两周期的相同需求。
  const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_PG_PORT:port='15432'}=process.env
  history.push(ids.pop())
  await owner.remove(history[2])
  for(const id of history)assert.match(id,/^rl-[a-f0-9]{20}$/)
  const replay=ages=>execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
    input:'SET search_path TO '+ns+'; '+history.map((id,i)=>
      `UPDATE sessions SET created=extract(epoch FROM now())-${ages[i]} WHERE id='${id}' AND state='deleted';`).join(' '),
    env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(state+'/pg-user','utf8').trim()}
  })
  replay([245,545,1445])
  await owner.ui(warm,{minIdle:0,maxIdle:2,demandWindowSeconds:60,predictionPeriodSeconds:300,ttlSeconds:180})
  const predicted=await wait(1)
  const stopped=await owner.ui(warm+'/scale',{expectedRule:predicted.rule.id,expectedRevision:predicted.rule.revision,replicas:0})
  assert.equal(stopped.rule.predictionPeriodSeconds,undefined)
  await wait(0)
  const adaptive={minIdle:0,maxIdle:2,demandWindowSeconds:60,historyWindows:3,ttlSeconds:180}
  for(const invalid of [{historyWindows:3},{...adaptive,historyWindows:2},{...adaptive,historyWindows:13}])
    await assert.rejects(owner.ui(warm,invalid),{status:400})
  // 近期没有创建，但历史窗口为 [2,1,0]，应保留一个空位。低谷 [0,0,2] 不因孤立突发继续占用配额。
  replay([70,70,130])
  await owner.ui(warm,adaptive)
  await wait(1)
  replay([190,190,250])
  const low=await wait(0)
  const fixed=await owner.ui(warm+'/scale',{expectedRule:low.rule.id,expectedRevision:low.rule.revision,replicas:0})
  assert.equal(fixed.rule.historyWindows,undefined)
  console.log('PASS 创建量触发 0→2→0、在用实例保留、手动覆盖、周期预测、历史频率补池和低谷回收')
} finally {
  await Promise.all(ids.map(id=>owner.remove(id)))
  await owner.ui(path,undefined,'DELETE')
  await until(async()=> (await owner.quota()).active===baseline.active,'配额回收',90)
  await owner.logout()
}
