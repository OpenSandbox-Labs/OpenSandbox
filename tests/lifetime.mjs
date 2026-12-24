// 只读观察、租期保活与绝对释放互相独立。真实时钟下只断言顺序与边界，不要求精确到某一毫秒。
import {client,assert,sleep,until,save} from './runtime.mjs'
const u=await client()
const before=await u.quota()
const ids=new Set()
// 集群创建、完整捕获和重新调度都计入绝对寿命。留出执行所有步骤的时间，仍按真实到期时刻核对回收。
const cluster=process.env.OPENSANDBOX_EXECUTOR==='kubernetes'
const lifetime=cluster?95:24
const create=async cfg=>{
  const row=await u.api('/sandboxes',cfg)
  ids.add(row.sandboxID)
  return '/sandboxes/'+row.sandboxID
}
const removed=async path=>{
  const sid=path.split('/').at(-1)
  await until(async()=>{
    try{await u.api(path);return false}catch(e){if(e.status===404)return true;if(e.status!==409)throw e}
  },'等待撤销实例访问',cluster?lifetime+15:20)
  // 404 只证明旧入口已失效。回执完成、终态事件、额度归还由最后一个数据库事务一起发布。
  let firstPhase
  const done=await until(async()=>{
    const {receipts}=await u.ui('governance?sid='+sid)
    assert.equal(receipts.length,1)
    const receipt=receipts[0]
    assert.equal(receipt.sandboxID,sid)
    assert.equal(receipt.cause,'lifetime_end')
    firstPhase??=receipt.phase
    return receipt.phase==='done'?receipt:null
  },'等待绝对寿命到期的清理回执')
  assert.ok(done.completedAt>=done.startedAt&&done.startedAt>=done.dueAt)
  return firstPhase
}
try{
  const path=await create({timeout:cluster?35:15,renewOnActivitySeconds:120,maxLifetimeSeconds:lifetime,idleSeconds:3})
  const first=await u.api(path)
  const sid=first.sandboxID
  const observe=()=>u.api(path+'/activity')
  for(let i=0;i<3;i++){
    assert.equal((await observe()).busy,false)
    await sleep(80)
  }
  const current=await u.api(path)
  assert.equal(current.revision,first.revision)
  assert.equal(current.deadline,first.deadline)
  const {pid}=await u.ui('sandboxes/'+sid+'/tool',{type:'background',code:'sleep 6'})
  const active=await observe()
  assert.equal(active.busy,true)
  assert.ok(active.jobs.some(p=>p.pid===pid&&p.kind==='background'))
  const during=await u.api(path)
  assert.ok(during.deadline>first.deadline)
  assert.ok(Math.abs(during.deadline-during.created-lifetime)<0.0001)
  await sleep(3850)
  assert.equal((await observe()).busy,true)
  await until(async()=>{try{return (await u.api(path)).state==='paused'}catch(e){if(e.status!==409)throw e}},'后台结束空闲暂停')
  const cold=await observe()
  assert.equal(cold.state,'paused')
  assert.deepEqual(cold.jobs,[])
  assert.equal((await u.quota()).active,before.active)
  console.log('PASS 只读观察不续期，业务请求续期至绝对上限，静默任务保活并在结束后缩零')
  await u.api(path+'/resume',{timeout:604800})
  const awake=await u.api(path)
  assert.equal(awake.lifecycle.releaseAt,first.lifecycle.releaseAt)
  assert.ok(Math.abs(awake.deadline-awake.created-lifetime)<0.0001)
  await u.api(path+'/timeout',{timeout:120})
  assert.equal((await u.api(path)).deadline,awake.deadline)
  await assert.rejects(()=>u.api(path,{maxLifetimeSeconds:900},'PATCH'),e=>e.status===400)
  await u.api(path+'/pause',{})
  const paused=await u.api(path)
  assert.equal(footprint(awake),footprint(paused))
  assert.equal(paused.expiresAt,first.lifecycle.releaseAt)
  const b=await create({timeout:60,idleSeconds:60,maxLifetimeSeconds:cluster?25:4})
  const [running,pausedPhase]=await Promise.all([removed(b),removed(path)])
  const ev=await u.ui('events')
  for(const id of ids){
    const ended=ev.filter(e=>e.sid===id&&e.action==='lifetime_end')
    assert.equal(ended.length,1)
    assert.equal(ended[0].state,'deleted')
  }
  console.log('PASS 连接、跨代唤醒和续租无法延长绝对寿命，运行及暂停两种状态均只释放一次')
  const gone=await u.quota()
  for(const k of ['active','sessions','cpuCount','memoryMB','diskSizeMB'])assert.equal(gone[k],before[k])
  save('lifetime',{busyBlockedIdle:true,readOnlyChangedRevision:false,absoluteLifetimeSeconds:lifetime,released:ids.size,firstReceiptPhase:{running,paused:pausedPhase}})
}finally{
  for(const id of ids)await u.remove(id)
  await u.logout()
}
function footprint(r){return [r.sandboxID,r.generation,r.lifecycle.releaseAt].join('/')}
