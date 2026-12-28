// 在独立测试命名空间采集真实的冻结/唤醒样本，不回拨事件或注入压力。
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { assert,client,sleep,until } from './runtime.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_PG_PORT:port='15432'}=process.env
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
const user=await client(),ids=[]
const before=await user.quota()
async function create(opts){
  const {sandboxID}=await user.api('/sandboxes',{timeout:120,autoPause:true,lightSleepAfterSeconds:1,idleSeconds:9,...opts})
  ids.push(sandboxID)
  assert.match(sandboxID,/^rl-[a-f0-9]{20}$/)
  return '/sandboxes/'+sandboxID
}
function stage(path){
  return execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'],{
    input:`SET search_path TO ${ns}; SELECT n.health#>>'{memoryPressure,stage}' FROM sessions s JOIN nodes n ON n.id=s.node WHERE s.id='${path.split('/').pop()}';`,
    env:{PATH:process.env.PATH,PGPASSWORD:readFileSync(state+'/pg-user','utf8').trim()},encoding:'utf8'
  }).trim()
}
const info=path=>user.api(path,undefined,'GET',{},[409])
const waitFor=(path,predicate,label)=>until(async()=>{
  const s=await info(path)
  return predicate(s)&&s
},label,40)
try {
  const path=await create({})
  for(let i=0;i<2;i++){
    await waitFor(path,s=>s.sleepMode==='light','自动浅睡')
    await user.api(path+'/connect',{timeout:120})
  }
  const fresh=await info(path)
  assert.equal(stage(path),'normal','快速唤醒回归需要低压力节点')
  await sleep(2250)
  const deferred=await info(path)
  assert.equal(deferred.state,'running')
  assert.ok(!deferred.sleepMode)
  assert.equal(deferred.last,fresh.last)
  assert.equal(deferred.deadline,fresh.deadline)
  const light=await waitFor(path,s=>s.sleepMode==='light','宽限结束后仍空闲则冻结')
  assert.equal(light.last,fresh.last)
  assert.equal(light.lifecycle.idleAt,fresh.lifecycle.idleAt)
  const deep=await waitFor(path,s=>s.state==='paused','按原空闲时钟深停')
  assert.equal(deep.pauseMode,'full')
  console.log('PASS 两次真实快速唤醒后避免立即重复冻结，浅睡和完整暂停沿用原空闲时钟')

  const protectedPath=await create({idleSeconds:3,protectBackground:true})
  await user.ui(protectedPath.slice(1)+'/tool',{type:'background',code:'sleep 30'})
  await sleep(4200)
  const busy=await user.api(protectedPath+'/activity')
  assert.equal(busy.state,'running')
  assert.ok(busy.busy&&busy.jobs.some(j=>j.kind==='background'))
  await user.api(protectedPath+'/timeout',{timeout:2})
  const expired=await waitFor(protectedPath,s=>s.state==='paused','后台作业不推迟租期截止')
  assert.equal(expired.pauseMode,'full')
  console.log('PASS 受保护后台任务跳过空闲回收，租期到达仍按约暂停')
} finally {
  await Promise.all(ids.map(id=>user.remove(id)))
  await until(async()=> (await user.quota()).active===before.active,'回收运行配额',60)
  await user.logout()
}
