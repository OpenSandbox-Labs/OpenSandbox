// 只对隔离测试空间实际拥有的隧道注入断线，保留远端已加密的完整检查点。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { assert, client, sleep, until } from './runtime.mjs'
import { existsSync } from 'node:fs'
const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_SSH_NODE:id}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(id,/^ssh-[a-f0-9]{20}$/)
const unit='opensandbox-tunnel-'+id+'.service'
const ctl=(...args)=>execFileSync('systemctl',[...args,unit],{encoding:'utf8'})
const key=state+'/runs/'+ns+'/ssh/'+id+(process.env.OPENSANDBOX_ARTIFACT_ENDPOINT?.startsWith('http://127.0.0.1:')?'/key-artifacts':'/key')
assert.ok(existsSync(key)&&ctl('cat').includes(' -i '+key+' '))
const admin=await client('admin'),user=await client()
const opts={...user.opts,requestTimeoutMs:90000,timeoutMs:300000}
const nodes=async()=>(await admin.ui('pools')).filter(p=>['pool-local',process.env.OPENSANDBOX_SSH_TEST_POOL].includes(p.id)).flatMap(p=>p.nodes)
const node=async()=>(await nodes()).find(n=>n.id===id)
const local=(await nodes()).find(n=>n.id!==id)
assert.ok(local.schedulable&&(await node()).schedulable)
const setLocal=async mode=>admin.ui('nodes/'+local.id,{mode,reason:'双机断线演练',revision:(await nodes()).find(n=>n.id===local.id).revision},'PATCH')
let paused=false,stopped=false
const boxes=[]
let failure
// 重连依赖远端 systemd 的重试周期，按秒检查，避免短时间打满管理端限流。
async function waitNode(predicate,label,seconds){
  await until(async()=>{
    const current=await node()
    if(current && predicate(current))return true
    await sleep(1000)
  },label,seconds)
}
try{
  await setLocal('paused')
  paused=true
  const {sandboxID}=await user.api('/sandboxes',{poolID:process.env.OPENSANDBOX_SSH_TEST_POOL,timeout:300})
  boxes.push(sandboxID)
  const box=await Sandbox.connect(sandboxID,opts)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxId)).node,id)
  await box.files.write('/home/user/proof','before-disconnect')
  // 仅文件存在无法区分只盘恢复与完整检查点恢复。
  assert.equal((await box.runCode('const prior = 17; prior',{language:'javascript'})).text,'17')
  assert.equal(await box.pause(),true)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxId)).state,'paused')
  await setLocal('ready')
  paused=false
  const revision=(await node()).revision
  ctl('stop')
  stopped=true
  await waitNode(n=>!n.online,'过期心跳退出调度',40)
  const fallback=await Sandbox.create('base',opts)
  boxes.push(fallback.sandboxId)
  assert.equal((await admin.ui('sandboxes/'+fallback.sandboxId)).node,local.id)
  console.log('PASS SSH 隧道中断，过期节点不接收新会话，新建实例落在本机')
  ctl('start')
  stopped=false
  await waitNode(n=>n.schedulable&&n.revision>revision,'远端 Worker 重连',120)
  console.log('PASS SSH 远端 Worker 已自动重新注册并可调度')
  const resumed=await Sandbox.connect(box.sandboxId,opts)
  assert.equal(resumed.sandboxId,box.sandboxId)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxId)).node,id)
  assert.equal((await resumed.runCode('prior + 1',{language:'javascript'})).text,'18')
  assert.equal(await resumed.files.read('/home/user/proof'),'before-disconnect')
  console.log('PASS SSH 隧道重建，远端服务自动重连，原检查点和文件可恢复')
}catch(error){
  failure=error
}finally{
  if(stopped)ctl('start')
  if(paused)await setLocal('ready')
  // 收集清理异常，避免失联时的 DELETE 503 覆盖真正的验收失败。
  const errors=failure?[failure]:[]
  for(const sid of boxes.reverse())await user.remove(sid).catch(e=>errors.push(e))
  await admin.logout().catch(e=>errors.push(e))
  await user.logout().catch(e=>errors.push(e))
  if(errors.length)throw new AggregateError(errors,'SSH 重连验收或清理失败')
}
