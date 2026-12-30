// 只读取本次验收实例的运行时状态和工作盘计数，不靠模拟时钟判断进程是否冻结。
import { execFileSync } from 'node:child_process'
import { existsSync,statSync,unlinkSync,writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert,client,request,root,sleep,testReplica,until,workPath } from './runtime.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_NODE:node='node-local'}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(node,/^[a-zA-Z0-9_-]+$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const dir=join(state,'runs',ns,'worker',node)
const replica=await testReplica()
const u=await client(),other=await client('other'),admin=await client('admin')
const before=await u.quota()
const ids=new Set(),keys=new Set()
const denied=(job,...codes)=>assert.rejects(job,e=>codes.includes(e.status))
const api=sid=>'/sandboxes/'+sid
const inspect=sid=>u.api(api(sid))
const pause=(sid,body={mode:'light'})=>u.api(api(sid)+'/pause',body)
const resume=sid=>u.api(api(sid)+'/connect',{timeout:180})
const js=async(box,code)=>(await box.runCode(code,{language:'javascript'})).text
const submit=(sid,code)=>u.ui('sandboxes/'+sid+'/tool',{type:'shell',code})
async function create(options={}){
  const {sandboxID:id}=await u.api('/sandboxes',{timeout:180,idleSeconds:120,...options})
  assert.match(id,/^rl-[a-f0-9]+$/)
  ids.add(id)
  return id
}
async function remove(sid){
  await u.remove(sid)
  ids.delete(sid)
  assert.ok(!existsSync(join(dir,sid)) && !existsSync(workPath(sid)))
}
function runtime(sid,op='state'){
  assert.ok(ids.has(sid))
  const result=execFileSync('.cache/runsc',['--root='+join(dir,'runsc'),op,sid],{encoding:'utf8'})
  if(op==='state')return JSON.parse(result).status
}
async function waitPaused(sid){
  return until(async()=>{
    try{
      const s=await inspect(sid)
      return s.state==='paused'?s:null
    }catch(e){if(e.status!==409)throw e}
  },'等待检查点发布',40)
}

try{
  const sid=await create()
  const box=await Sandbox.connect(sid,u.opts)
  assert.equal(await js(box,'let retained=41;retained'),'41')
  const counter=join(workPath(sid),'ticks')
  await u.ui('sandboxes/'+sid+'/tool',{type:'background',code:'while true; do echo x >> /home/user/ticks; sleep 0.15; done'})
  await until(()=>existsSync(counter)&&statSync(counter).size>3,'后台写入')
  const awake=await inspect(sid)
  const allocated=await u.quota()
  await denied(other.api(api(sid)+'/pause',{mode:'light'}),404)
  for(const bad of [{memory:false},{keepMemory:true}])await denied(pause(sid,{...bad,mode:'light'}),400)
  await pause(sid)
  const cold=await inspect(sid)
  assert.equal(cold.state,'running')
  assert.equal(cold.sleepMode,'light')
  assert.equal(cold.generation,awake.generation)
  assert.equal(cold.snapshotBytes,0)
  assert.equal(runtime(sid),'paused')
  assert.ok(!existsSync(join(dir,sid,'snapshot')))
  const size=statSync(counter).size
  const again=await fetch(replica+api(sid)+'/pause',{method:'POST',headers:{...u.login,'content-type':'application/json'},body:JSON.stringify({mode:'light'}),signal:AbortSignal.timeout(10000)})
  assert.equal(again.status,204)
  await denied(u.api(api(sid)+'/commands'),409)
  await denied(u.api(api(sid)+'/snapshots',{}),409)
  await denied(u.api(api(sid)+'/resources',{memoryMB:512},'PATCH'),409)
  assert.equal((await u.ui('sandboxes/'+sid)).sleepMode,'light')
  const activity=await u.api(api(sid)+'/activity')
  assert.equal(activity.sleepMode,'light')
  assert.deepEqual(activity.jobs,[])
  await sleep(720)
  assert.equal(statSync(counter).size,size)
  const observed=await inspect(sid)
  assert.equal(observed.revision,cold.revision)
  assert.equal(observed.deadline,awake.deadline)
  assert.equal(observed.last,awake.last)
  assert.equal(observed.calls,awake.calls)
  assert.ok(observed.computeSeconds>cold.computeSeconds)
  const sleeping=await u.quota()
  assert.equal(sleeping.active,before.active+1)
  for(const k of ['active','sessions','cpuCount','memoryMB','diskSizeMB'])assert.equal(sleeping[k],allocated[k])
  const connected=await resume(sid)
  assert.ok(!connected.sleepMode)
  assert.equal(runtime(sid),'running')
  assert.equal(connected.generation,awake.generation)
  await until(()=>statSync(counter).size>size,'显式连接恢复后台写入')
  await pause(sid)
  assert.equal(await js(box,'++retained'),'42')
  assert.equal((await inspect(sid)).generation,awake.generation)
  const events=await u.ui('events?q='+sid)
  for(const action of ['light_sleep','light_wake'])assert.equal(events.filter(e=>e.action===action).length,2)
  console.log('PASS 真实冻结与同代唤醒，双 API 重试无重复事件，观察不续期，保留配额和计量')

  await u.api(api(sid),{autoResume:false},'PATCH')
  await pause(sid)
  await denied(submit(sid,'echo unexpected > side-effect'),409)
  assert.equal(runtime(sid),'paused')
  assert.ok(!existsSync(join(workPath(sid),'side-effect')))
  await u.api(api(sid)+'/resume',{})
  assert.equal(await js(box,'retained'),'42')
  await pause(sid)
  // 只在本次实例目录制造临时写入冲突。清除冲突后后台对账必须保留冻结与原内存。
  const blocked=join(dir,sid,'pending')
  writeFileSync(blocked,'collision',{flag:'wx'})
  try {
    await denied(pause(sid,{}),503)
    assert.equal(runtime(sid),'paused')
  } finally {unlinkSync(blocked)}
  await until(async()=>{
    try{return (await inspect(sid)).sleepMode==='light'}catch(e){if(e.status!==409)throw e}
  },'检查点失败后回到浅休眠')
  await pause(sid,{})
  const deep=await inspect(sid)
  assert.equal(deep.state,'paused')
  assert.equal(deep.pauseMode,'full')
  assert.ok(!deep.sleepMode&&deep.snapshotBytes>0)
  assert.equal((await u.quota()).active,before.active)
  const restored=await Sandbox.connect(sid,u.opts)
  assert.equal(await js(restored,'retained'),'42')
  assert.equal((await inspect(sid)).generation,awake.generation+1)
  await remove(sid)
  console.log('PASS 禁用自动恢复后不能投递命令，显式连接可唤醒，检查点写入冲突后仍冻结，重试完整暂停恢复变量')

  const disk=await create()
  const old=await Sandbox.connect(disk,u.opts)
  await old.commands.run('echo kept > marker')
  assert.equal(await js(old,'let transient=1;transient'),'1')
  await pause(disk)
  await pause(disk,{mode:'filesystem'})
  const stored=await inspect(disk)
  assert.equal(stored.pauseMode,'filesystem')
  assert.ok(!stored.sleepMode)
  const boot=await Sandbox.connect(disk,u.opts)
  assert.equal((await boot.commands.run('cat marker')).stdout,'kept\n')
  assert.equal(await js(boot,'typeof transient === "undefined" ? 1 : 0'),'1')
  await remove(disk)
  console.log('PASS 浅休眠转只盘暂停，显式冷启保留工作盘、清空内存')

  // 只改变本次测试创建的空实例，复现运行时命令已生效、持久状态尚未提交时的中断窗口。
  const drift=await create()
  const reconcile=async()=>admin.ui('sandboxes/'+drift+'/actions',{
    action:'reconcile',reason:'核对浅休眠切换中断',revision:(await inspect(drift)).revision
  })
  runtime(drift,'pause')
  await reconcile()
  assert.equal(runtime(drift),'running')
  await pause(drift)
  runtime(drift,'resume')
  await reconcile()
  assert.equal(runtime(drift),'paused')
  assert.equal((await inspect(drift)).sleepMode,'light')
  await remove(drift)
  console.log('PASS 切换中断后对账以已提交状态为准，分别恢复运行与冻结')

  const shared=await create({templateID:'web'})
  const links=api(shared)+'/ports/8000/links'
  const grant=await request(links,u.login,{})
  const key=await u.ui('keys',{description:'浅休眠验收',policy:{actions:['execute'],sandboxID:shared}})
  keys.add(key.id)
  const auth={'x-api-key':key.secret}
  const token=await request(api(shared)+'/connect',auth,{})
  await pause(shared)
  await denied(request(api(shared)+'/connect',auth,{}),409)
  await denied(request('/execute',{'x-access-token':token.envdAccessToken,'e2b-sandbox-id':shared},{language:'js',code:'1+1'}),409)
  await denied(u.ui('sandboxes/'+shared+'/debug-key',{seconds:60}),403)
  await denied(request(links,u.login,{}),409)
  assert.deepEqual(await request(links,u.login),[])
  const visit=()=>request('/shared-preview',{'x-opensandbox-share':grant.token})
  await denied(visit(),404)
  assert.equal(runtime(shared),'paused')
  await resume(shared)
  await denied(visit(),404)
  await remove(shared)
  console.log('PASS 无生命周期权限不能唤醒，冻结期间禁止签发临时密钥或端口分享，旧分享在唤醒后仍失效')

  const timed=await create({idleSeconds:2})
  await pause(timed)
  const idle=await waitPaused(timed)
  assert.equal(idle.pauseMode,'full')
  assert.equal((await u.quota()).active,before.active)
  await remove(timed)
  const end=await create()
  await pause(end)
  await u.api(api(end)+'/timeout',{timeout:2})
  assert.equal(runtime(end),'paused')
  assert.equal((await waitPaused(end)).pauseMode,'full')
  await remove(end)
  const expiring=await create({autoPause:false})
  await pause(expiring)
  await u.api(api(expiring)+'/timeout',{timeout:2})
  const receipt=await until(async()=>{
    const [r]=(await u.ui('governance?sid='+expiring)).receipts
    return r?.completedAt&&r
  },'到期释放浅休眠实例')
  assert.equal(receipt.cause,'lease_end')
  assert.ok(!existsSync(join(dir,expiring)) && !existsSync(workPath(expiring)))
  ids.delete(expiring)
  console.log('PASS 浅休眠的空闲与租期按原策略转深停或释放，手动调整期限不解冻')

  const final=await create()
  await pause(final)
  await remove(final)
  const after=await u.quota()
  for(const k of ['active','sessions','cpuCount','memoryMB','diskSizeMB'])assert.equal(after[k],before[k])
  console.log('PASS 直接释放浅休眠实例回收工作盘和额度')
} finally {
  for(const key of keys) await u.ui('keys/'+key,undefined,'DELETE')
  for(const id of ids)await u.remove(id)
  await Promise.all([u.logout(),other.logout(),admin.logout()])
}
