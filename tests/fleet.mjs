// 同机独立 gVisor 节点。只对本目录、当前验收空间内通过身份校验的第二个 Worker 注入故障。
import {assert,client,root,testReplica,until} from './runtime.mjs'
import {existsSync,readFileSync,realpathSync} from 'node:fs'
import {spawnSync} from 'node:child_process'
import {createHmac,randomUUID} from 'node:crypto'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_FLEET_PORT:port}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(port,/^[1-5][0-9]{4}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const second=await testReplica(), tenant=await client(), admin=await client('admin'), other=await client('other')
const dir=state+'/runs/'+ns, bin=realpathSync('target/debug/opensandbox')
const text=path=>readFileSync(path,'utf8')
const boot=(pool,ok=true)=>{
  const env={...process.env,OPENSANDBOX_NODE:'fleet-b',OPENSANDBOX_WORKER_PORT:port,OPENSANDBOX_POOL_ID:pool}
  const result=spawnSync(bin,['worker-up'],{env,encoding:'utf8',timeout:60000})
  assert.equal(result.status,ok?0:1,'Worker 注册状态异常 '+result.stderr)
}
function worker(){
  const [pid,tick]=text(dir+'/worker-fleet-b.pid').trim().split(' ')
  assert.match(pid,/^[1-9]\d+$/)
  const proc='/proc/'+pid
  assert.equal(text(proc+'/stat').split(') ').at(-1).split(' ')[19],tick)
  assert.equal(realpathSync(proc+'/exe'),bin)
  assert.equal(realpathSync(proc+'/cwd'),process.cwd())
  assert.equal(text(proc+'/cmdline').split('\0')[1],'worker')
  const env=text(proc+'/environ').split('\0')
  for(const value of ['OPENSANDBOX_NAMESPACE='+ns,'OPENSANDBOX_NODE=fleet-b','OPENSANDBOX_WORKER_PORT='+port])assert.ok(env.includes(value))
  return Number(pid)
}
const gone=pid=>until(()=>!existsSync('/proc/'+pid+'/exe'),'Worker 退出')
const nodes=async()=> (await admin.ui('pools')).flatMap(p=>p.nodes)
const node=async id=>(await nodes()).find(n=>n.id===id)
const patch=async(id,update)=>admin.ui('nodes/'+id,{revision:(await node(id)).revision,reason:'节点维护演练',...update},'PATCH')
const policy=(id,change)=>admin.ui('pools/'+id,{reason:'资源池准入演练',...change},'PATCH')
const drain=async id=>admin.ui('nodes/'+id+'/drain',{confirm:id,revision:(await node(id)).revision,reason:'保留进行中的任务'})
const reject=(promise,status)=>assert.rejects(promise,e=>e.status===status)
const work=(name,sid)=>dir+'/worker/'+name+'/'+sid+'/work'
const session=sid=>admin.ui('sandboxes/'+sid)
const receipt=rid=>admin.ui('requests/'+rid)
async function post(api,path,body,codes=[200],extra={}){
  const res=await fetch(api+path,{method:'POST',headers:{...tenant.login,'content-type':'application/json',...extra},
    body:JSON.stringify(body),redirect:'error',signal:AbortSignal.timeout(30000)})
  const rid=res.headers.get('x-request-id')
  assert.ok(rid)
  const raw=await res.text(), data=raw?JSON.parse(raw):null
  assert.ok(codes.includes(res.status),path+' HTTP '+res.status+' '+data?.reason+' '+rid)
  return {status:res.status,rid,data}
}
const command=(api,sid,code,status=200)=>post(api,'/console/sandboxes/'+sid+'/tool',{type:'shell',code},[status])
const create=(api,poolID,codes=[201],extra={})=>post(api,'/sandboxes',{poolID,idleSeconds:180,timeout:300},codes,extra)
// 同一份合法的只读请求，在节点换代前能读取原实例，换代后即使端口、节点名、工作盘不变也必须拒绝。
function signedInspect(instance,sid){
  const body=JSON.stringify({team:'demo',sid,op:'inspect',rid:randomUUID(),args:{},admin:true})
  const mac=createHmac('sha256',text(state+'/worker.key').trim()).update(ns+':'+instance+':job:').update(body).digest('hex')
  return async()=>{
    worker()
    const res=await fetch('http://127.0.0.1:'+port+'/internal/job',{method:'POST',headers:{'x-opensandbox-worker':mac,'content-type':'application/json'},
      body,redirect:'error',signal:AbortSignal.timeout(5000)})
    await res.arrayBuffer()
    return res.status
  }
}

const a='fleet-a',b='fleet-b'
const pools=await Promise.all(['甲池','乙池'].map(name=>admin.ui('pools',{name,kind:'gvisor'})))
const [pa,pb]=pools.map(p=>p.id)
const limits={active:1,cpuCount:1,memoryMB:512,diskSizeMB:128}
assert.ok(pools.every(p=>p.connected===false))
await policy(pb,{accounts:['acct-demo']})
await reject(tenant.api('/sandboxes',{poolID:pb}),503)
await patch(a,{pool:pa,limits})
boot(pb)
boot(pa,false)
boot(pb)
await patch(b,{limits:{...limits,cpuCount:2}})
assert.equal((await admin.ui('pools/'+pb+'/check',{})).workers,1)
assert.equal((await node(b)).pool,pb)
assert.deepEqual((await nodes()).map(n=>n.id).sort(),[a,b])
for(const n of await nodes()){
  assert.ok(n.online&&n.schedulable)
  assert.match(n.health.runtime,/gVisor/)
}
assert.notEqual(text(dir+'/worker/'+a+'/identity'),text(dir+'/worker/'+b+'/identity'))
await reject(other.api('/sandboxes',{poolID:pb}),503)
assert.ok(!(await other.ui('me')).pools.some(p=>p.id===pb))
assert.equal((await create(root,pb,[201])).data.pool,pb)
let y=(await tenant.api('/sandboxes'))[0].sandboxID
assert.equal((await session(y)).node,b)
await tenant.remove(y)
console.log('PASS 原生池显式注册、零节点拒绝、账号授权、定向执行与目录身份隔离')

// 两个 API 争同一槽位，未指定池的请求仍能分流到另一节点。
const results=await Promise.all([root,second].map(api=>create(api,pa,[201,503])))
assert.deepEqual(results.map(r=>r.status).sort(),[201,503])
const x=results.find(r=>r.status===201).data.sandboxID
const key={'idempotency-key':randomUUID()}
const allocated=await create(second,undefined,[201],key)
y=allocated.data.sandboxID
assert.equal((await create(root,undefined,[201],key)).data.sandboxID,y)
assert.equal((await session(x)).node,a)
assert.equal((await session(y)).node,b)
assert.equal((await tenant.quota()).active,2)
const before=await node(b)
assert.equal(before.remaining.active,0)
assert.equal(before.limits.cpuCount,2)
assert.equal((await node(a)).limits.cpuCount,1)
await reject(patch(b,{pool:pa}),409)
await Promise.all([command(second,x,'echo A > proof'),command(root,y,'echo B > proof')])
for(const [host,sid,label,elsewhere] of [[a,x,'A',b],[b,y,'B',a]]){
  assert.equal(text(work(host,sid)+'/proof').trim(),label)
  assert.ok(!existsSync(work(elsewhere,sid)))
}
console.log('PASS 双 API 并发争抢、独立容量、跨池分流、幂等与实例归属')

const busy=command(second,x,'echo begin > running; sleep 3; echo complete >> running')
await until(()=>existsSync(work(a,x)+'/running'),'作业开始')
const current=await drain(a)
assert.deepEqual(current.skipped,[x])
assert.equal((await busy).data.exitCode,0)
assert.equal(text(work(a,x)+'/running'),'begin\ncomplete\n')
assert.equal((await command(root,x,'grep -qx A proof')).data.exitCode,0)
await tenant.ui('sandboxes/'+x+'/tool',{type:'background',code:'sleep 2; touch background-done'})
assert.deepEqual((await drain(a)).skipped,[x])
await until(()=>existsSync(work(a,x)+'/background-done'),'后台作业完成')
assert.deepEqual((await drain(a)).paused,[x])
assert.equal((await session(x)).state,'paused')
assert.ok(!existsSync(work(a,x)+'/proof'))
await reject(tenant.api('/sandboxes/'+x+'/connect',{}),503)
await reject(tenant.api('/sandboxes',{poolID:pa}),503)
await patch(a,{mode:'ready'})
await tenant.api('/sandboxes/'+x+'/connect',{})
assert.equal(text(work(a,x)+'/proof'),'A\n')
await policy(pb,{mode:'draining'})
assert.equal((await command(second,y,'grep -qx B proof')).data.exitCode,0)
await policy(pb,{mode:'ready'})
console.log('PASS 排空跳过在途作业，空闲实例完整暂停，停调拒绝新建和恢复，解除维护后原盘继续工作')

const old=(await receipt(allocated.rid)).request.trace.worker
assert.equal(old.node,b)
const prior=signedInspect(old.instance,y)
assert.equal(await prior(),200)
const write=command(second,y,'echo once >> operation; sleep 2; echo finished >> operation',503)
await until(()=>existsSync(work(b,y)+'/operation'),'真实写入发生')
const pid=worker()
process.kill(pid,'SIGKILL')
await gone(pid)
const interrupted=await write
assert.equal((await command(root,x,'grep -qx A proof')).data.exitCode,0)
boot(pa,false)
boot(pb)
assert.equal(await prior(),403)
await reject(patch(b,{revision:before.revision,mode:'paused'}),409)
const record=await receipt(interrupted.rid)
assert.ok(record.events.some(e=>e.action==='outcome_unknown'&&e.sid===y))
assert.equal((await session(y)).node,b)
await until(()=>text(work(b,y)+'/operation').includes('finished'),'原客体继续执行')
assert.equal(text(work(b,y)+'/operation'),'once\nfinished\n')
assert.equal((await create(root,undefined,[201],key)).data.sandboxID,y)
assert.equal((await tenant.quota()).active,2)
console.log('PASS 写入中断后按原请求号核实结果未知，旧代次请求与策略均失效，无重放或重复占额')

await tenant.remove(x)
const stale=worker()
process.kill(stale,'SIGSTOP')
try{
  await until(async()=>!(await node(b)).online,'心跳真实超时',23)
  assert.equal((await node(b)).actual,null)
  await reject(tenant.api('/sandboxes',{poolID:pb}),503)
  const routed=await create(second)
  const z=routed.data.sandboxID
  assert.equal((await session(z)).node,a)
  await tenant.remove(z)
  assert.equal((await command(root,y,'echo stale >> operation',503)).data.reason,'runtime')
}finally{
  if(worker()===stale)process.kill(stale,'SIGCONT')
}
await gone(stale)
boot(pb)
assert.equal((await command(second,y,'grep -qx B proof')).data.exitCode,0)
assert.equal(text(work(b,y)+'/operation'),'once\nfinished\n')
await tenant.remove(y)
const used=await tenant.quota()
assert.equal(used.active,0)
assert.equal(used.sessions,0)
assert.ok((await nodes()).every(n=>n.schedulable&&n.allocated.active===0))
assert.ok((await admin.ui('audit?q=node.drain')).length>=2)
await Promise.all([tenant.logout(),other.logout(),admin.logout()])
console.log('PASS 失联后只向健康节点分配，旧进程恢复不能续租，原节点重注册成功，双节点配额归零')
