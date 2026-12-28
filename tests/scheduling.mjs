// 使用独立测试库、两台本机执行进程和两个 API；所有调度断言都来自实际实例归属。
import {assert,client,root,testReplica} from './runtime.mjs'
import {spawnSync} from 'node:child_process'
import {randomUUID} from 'node:crypto'
const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
const [admin,tenant,other]=await Promise.all([client('admin'),client(),client('other')])
const a='fleet-a',b='fleet-b'
const {id:poolID}=await admin.ui('pools',{name:'分片池',kind:'gvisor'})
const node=async id=>(await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id===id)
const patch=async(id,limits,extra={})=>admin.ui('nodes/'+id,{revision:(await node(id)).revision,reason:'分片调度演练',limits,...extra},'PATCH')
const owner=async id=>(await admin.ui('sandboxes/'+id)).node
const create=async(api=root,user=tenant,key=randomUUID(),codes=[201])=>{
  const r=await fetch(api+'/sandboxes',{method:'POST',headers:{...user.login,'content-type':'application/json','idempotency-key':key},
    body:JSON.stringify({poolID,idleSeconds:180,timeout:300}),signal:AbortSignal.timeout(60000)})
  const data=await r.json()
  assert.ok(codes.includes(r.status),'创建 HTTP '+r.status+' '+data.reason)
  if(!r.ok)return null
  assert.equal(data.pool,poolID)
  return data.sandboxID
}
const limits={active:2,cpuCount:2,memoryMB:1024,diskSizeMB:512}
await patch(a,limits,{pool:poolID})
const result=spawnSync('target/debug/opensandbox',['worker-up'],{env:{...env,OPENSANDBOX_NODE:b,OPENSANDBOX_WORKER_PORT:env.OPENSANDBOX_FLEET_PORT},timeout:60000})
assert.equal(result.status,0)
// 第二个 API 首次建索引时池内只有 A。B 入池后马上通过副本下单，不等待下轮心跳。
const started=spawnSync('target/debug/opensandbox',['api-up'],{env:{...env,OPENSANDBOX_PORT:env.OPENSANDBOX_SECOND_PORT},timeout:60000})
assert.equal(started.status,0)
const replica=await testReplica()
await patch(b,limits,{pool:poolID})
assert.equal((await admin.ui('pools/'+poolID+'/check',{})).workers,2)
await assert.rejects(patch(a,{shard:256}),e=>e.status===400)
await assert.rejects(patch(a,{reservePercent:91}),e=>e.status===400)
// 先让字典序靠后的节点持有一个实例，再开放全部候选，验证填充优先于按名称选空节点。
await patch(a,{}, {mode:'paused'})
const first=await create()
await patch(a,{}, {mode:'ready'})
const second=await create(replica)
assert.equal(await owner(first),b)
assert.equal(await owner(second),b,'副本应复用刚入池且已有实例的节点 B')
await tenant.remove(second)
await patch(b,{reservePercent:50})
const spill=await create(replica)
assert.equal(await owner(spill),a)
await tenant.remove(spill)
await tenant.remove(first)
console.log('PASS 同池优先压实已有节点，保留一半 CPU 后新单改选空节点')
await patch(a,{shard:1})
await patch(b,{shard:2,reservePercent:0})
const one=await create()
const preferred=await owner(one)
await tenant.remove(one)
await patch(a,{shard:2})
await patch(b,{shard:1})
const two=await create(replica)
const target=await owner(two)
assert.notEqual(target,preferred)
const summary=await admin.ui('nodes/'+target+'/drain',{confirm:target,revision:(await node(target)).revision,reason:'分片排空'})
assert.deepEqual(summary.paused,[two])
const fallback=await create()
assert.equal(await owner(fallback),preferred)
await tenant.remove(fallback)
await patch(target,{}, {mode:'ready'})
await tenant.api('/sandboxes/'+two+'/connect',{})
assert.equal(await owner(two),target)
await tenant.remove(two)
console.log('PASS 分片互换后另一 API 选择同一分片，排空后跨片回退，恢复仍在原节点')
// 不同账号不会共用账号锁；只剩一个槽位时必须由节点锁阻止超配，不能落到另一个空池。
await patch(a,{active:1})
await patch(b,{active:2},{pool:'pool-local'})
assert.equal((await node(b)).pool,'pool-local')
const users=[tenant,other]
const ids=await Promise.all(users.map((user,i)=>create([root,replica][i],user,randomUUID(),[201,503])))
assert.equal(ids.filter(Boolean).length,1)
const i=ids.findIndex(Boolean)
assert.equal(await owner(ids[i]),a)
assert.equal((await node(a)).allocated.active,1)
assert.equal((await users[1-i].quota()).active,0)
await users[i].remove(ids[i])
const key=randomUUID()
const retry=await Promise.all([root,replica].map(api=>create(api,tenant,key,[200,201])))
assert.equal(retry[0],retry[1])
assert.equal((await tenant.quota()).active,1)
await tenant.remove(retry[0])
assert.equal((await tenant.quota()).active,0)
// 两个池都有在线节点，使用相同的物理上限，验证改动只影响目标池的实际准入。
const shape={cpuCount:0.5,memoryMB:256,diskSizeMB:128}
await patch(a,{...shape,active:2})
await patch(b,{...shape,active:2})
const setRatios=(id,overcommit)=>admin.ui('pools/'+id,{overcommit,reason:'双在线池调度验收'},'PATCH')
const unit={cpu:1,memory:1,disk:1},double={cpu:2,memory:2,disk:2}
const place=async(id,worker)=>{
  const {sandboxID}=await tenant.api('/sandboxes',{poolID:id,timeout:240,...shape})
  assert.equal(await owner(sandboxID),worker)
  return sandboxID
}
for(const [expanded,enabled,limited,disabled] of [[poolID,a,'pool-local',b],['pool-local',b,poolID,a]]){
  await setRatios(expanded,double)
  await setRatios(limited,unit)
  const first=await place(limited,disabled)
  await assert.rejects(place(limited,disabled),e=>e.status===503)
  await tenant.remove(first)
  const left=await place(expanded,enabled)
  const right=await place(expanded,enabled)
  await Promise.all([tenant.remove(left),tenant.remove(right)])
}
console.log('PASS 双在线池交换三维超卖策略，只有放大容量的池能接纳第二个实例')
await Promise.all([admin.logout(),tenant.logout(),other.logout()])
console.log('PASS 跨账号双副本抢占同一槽位只成功一次，相同幂等键不重复创建或扣额')
