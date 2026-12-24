// 只对隔离测试空间实际拥有的隧道注入断线，保留远端已加密的完整检查点。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { assert, client, until } from './runtime.mjs'
import { existsSync } from 'node:fs'
const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_SSH_NODE:id}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(id,/^ssh-[a-f0-9]{20}$/)
const unit='opensandbox-tunnel-'+id+'.service'
const ctl=(...args)=>execFileSync('systemctl',[...args,unit],{encoding:'utf8'})
const key=state+'/runs/'+ns+'/ssh/'+id+'/key'
assert.ok(existsSync(key)&&ctl('cat').includes(' -i '+key+' '))
const admin=await client('admin'),user=await client()
const opts={...user.opts,requestTimeoutMs:90000,timeoutMs:300000}
const nodes=async()=>(await admin.ui('pools')).find(p=>p.id==='pool-local').nodes
const node=async()=>(await nodes()).find(n=>n.id===id)
const local=(await nodes()).find(n=>n.id!==id)
assert.ok(local.schedulable&&(await node()).schedulable)
const setLocal=async mode=>admin.ui('nodes/'+local.id,{mode,reason:'双机断线演练',revision:(await nodes()).find(n=>n.id===local.id).revision},'PATCH')
let paused=false,stopped=false
const boxes=[]
try{
  await setLocal('paused')
  paused=true
  const box=await Sandbox.create('base',opts)
  boxes.push(box.sandboxId)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxId)).node,id)
  await box.files.write('/home/user/proof','before-disconnect')
  await box.pause()
  await setLocal('ready')
  paused=false
  const revision=(await node()).revision
  ctl('stop')
  stopped=true
  await until(async()=>!(await node()).online,'过期心跳退出调度',40)
  const fallback=await Sandbox.create('base',opts)
  boxes.push(fallback.sandboxId)
  assert.equal((await admin.ui('sandboxes/'+fallback.sandboxId)).node,local.id)
  console.log('PASS SSH 隧道中断，过期节点不接收新会话，新建实例落在本机')
  ctl('start')
  stopped=false
  await until(async()=>{const n=await node();return n.schedulable&&n.revision>revision},'远端 Worker 重连',120)
  const resumed=await Sandbox.connect(box.sandboxId,opts)
  assert.equal(await resumed.files.read('/home/user/proof'),'before-disconnect')
  console.log('PASS SSH 隧道重建，远端服务自动重连，原检查点和文件可恢复')
}finally{
  if(stopped)ctl('start')
  if(paused)await setLocal('ready')
  for(const sid of boxes.reverse())await user.remove(sid)
  await admin.logout()
  await user.logout()
}
