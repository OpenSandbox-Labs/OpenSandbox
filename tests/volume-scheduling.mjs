// 两个 API 争用同一独占卷。只有隔离测试空间可以停调管理节点和创建测试卷。
import {randomBytes} from 'node:crypto'
import {assert,client,root,testReplica} from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const second=await testReplica()
const [user,other,admin]=await Promise.all([client(),client('other'),client('admin')])
const suffix=randomBytes(5).toString('hex')
const volumes=[],sessions=new Set()
const pools=()=>admin.ui('pools')
const nodes=async()=> (await pools()).flatMap(p=>p.nodes)
const mode=async (node,mode)=>admin.ui('nodes/'+node,
  {revision:(await nodes()).find(n=>n.id===node).revision,mode,reason:'共享卷调度验证'},'PATCH')
async function onNode(id,run){
  const paused=[]
  try{
    for(const n of await nodes())if(n.id!==id&&n.online&&n.mode==='ready'){
      await mode(n.id,'paused')
      paused.push(n.id)
    }
    return await run()
  }finally{for(const id of paused)await mode(id,'ready')}
}
const shell=async(sid,code)=>{
  const out=await user.ui('sandboxes/'+sid+'/tool',{type:'shell',code})
  assert.equal(out.exitCode,0,Buffer.from(out.stderr||'', 'base64').toString().slice(-256))
  return Buffer.from(out.stdout,'base64').toString().trim()
}
const deny=(promise,status)=>assert.rejects(promise,e=>e.status===status)
const volume=async(type,options={})=>{
  const row=await user.ui('volumes',{name:'vol-'+type+'-'+suffix,type,sizeMB:16,...options})
  volumes.push(row.id)
  return row
}
const create=async(body={})=>{
  const {sandboxID}=await user.api('/sandboxes',{timeout:240,...body})
  sessions.add(sandboxID)
  return sandboxID
}
const remove=async id=>{
  await user.remove(id)
  sessions.delete(id)
}
async function post(origin,path,params){
  const r=await fetch(origin+path,{method:'POST',redirect:'error',signal:AbortSignal.timeout(90000),
    headers:{...user.login,'content-type':'application/json'},body:JSON.stringify(params)})
  const raw=await r.text(),body=raw?JSON.parse(raw):{}
  if(r.ok && path==='/sandboxes')sessions.add(body.sandboxID)
  return {ok:r.ok,status:r.status,body}
}
const failures=[]
function winner(results){
  assert.equal(results.filter(r=>r.ok).length,1)
  const lost=results.find(r=>!r.ok)
  assert.deepEqual([lost.status,lost.body.reason],[409,'volume_in_use'])
  return results.find(r=>r.ok).body
}
try {
  await deny(user.ui('volumes',{name:'invalid-'+suffix,shareable:'false'}),400)
  const v=await volume('local',{shareable:false})
  assert.equal(v.shareable,false)
  const mount={name:v.id,path:'/mnt/data'},params={timeout:240,volumeMounts:[mount]}
  await deny(other.api('/sandboxes',params),404)
  const home={name:v.id,path:'/home/user'}
  await deny(create({keepWorkspace:'true'}),400)
  await deny(create({keepWorkspace:true,volumeMounts:[home]}),400)
  await deny(create({diskSizeMB:32,volumeMounts:[home]}),400)
  await deny(create({volumeMounts:[{...home,readOnly:true}]}),400)
  await deny(create({volumeMounts:[{...home,subPath:'part'}]}),400)
  await deny(create({volumeMounts:Array(6).fill(home)}),400)
  await deny(user.ui('templates',{name:'bad-'+suffix,volumeMounts:[home]}),400)
  const first=winner(await Promise.all([root,second].map(api=>post(api,'/sandboxes',params)))).sandboxID
  const firstURL='/sandboxes/'+first
  assert.equal((await admin.ui('sandboxes/'+first)).node,v.node)
  await deny(create({volumeMounts:[{...mount,readOnly:true}]}),409)
  const refs=async()=>{
    const {instances,activeInstances}=(await user.ui('volumes')).find(r=>r.id===v.id)
    return [instances,activeInstances]
  }
  assert.deepEqual(await refs(),[1,1])
  await user.api(firstURL+'/pause',{})
  assert.deepEqual(await refs(),[1,0],'完整暂停后保留引用，但释放独占权')
  const next=await onNode(v.node,()=>create({poolID:v.pool})),route='/sandboxes/'+next+'/volume-mounts'
  const hot={name:v.id,path:'/mnt/live/data'}
  await user.api(route,hot)
  await deny(user.api(firstURL+'/connect',{}),409)
  assert.deepEqual(await refs(),[2,1])
  await user.api(route,{...hot,action:'detach'})
  const access=(mountBlocked,expectedRevision)=>user.ui('volumes/'+v.id+'/access',{mountBlocked,expectedRevision},'PATCH')
  await access(true,0)
  await deny(user.api(firstURL+'/connect',{}),403)
  await deny(user.api(route,hot),403)
  await access(false,1)
  winner(await Promise.all([post(root,firstURL+'/connect',{}),post(second,route,hot)]))
  await deny(access(true,2),409)
  await deny(user.ui('volumes/'+v.id,undefined,'DELETE'),409)
  await remove(next)
  await remove(first)
  assert.deepEqual(await refs(),[0,0])
  console.log('PASS 独占卷跨副本创建与唤醒竞争、热挂载、暂停引用、撤权及工作目录入参')

  const ro=await onNode(v.node,()=>volume('local',{name:'ro-'+suffix,readOnly:true,poolID:v.pool}))
  assert.equal(ro.shareable,true)
  await deny(create({volumeMounts:[{name:ro.id,path:'/home/user'}]}),400)
  const workspace=await create({volumeMounts:[home,{name:ro.id,path:'/mnt/extra'}]})
  const ws='/sandboxes/'+workspace
  assert.equal((await user.api(ws)).diskSizeMB,v.sizeMB)
  await shell(workspace,'test -d /mnt/extra && echo '+suffix+' > /home/user/proof')
  for(const memory of [false,true]){
    const [result]=await user.api(ws+'/fork',{count:1,memory})
    assert.ok(result.sandbox?.sandboxID,JSON.stringify(result.error))
    const child=result.sandbox.sandboxID
    sessions.add(child)
    assert.equal(await shell(child,'test -d /mnt/extra && cat /home/user/proof'),suffix)
    await shell(child,'echo branch > /home/user/proof')
    assert.equal(await shell(child,'cat /home/user/proof'),'branch')
    assert.equal(await shell(workspace,'cat /home/user/proof'),suffix)
    assert.deepEqual(await refs(),[1,1],'新分支必须拥有独立工作盘')
    await remove(child)
  }
  await user.api(ws+'/pause',{})
  await user.api(ws+'/connect',{})
  assert.equal(await shell(workspace,'cat /home/user/proof'),suffix)
  await remove(workspace)
  const reused=await create(params)
  assert.equal(await shell(reused,'cat /mnt/data/proof'),suffix)
  await remove(reused)
  console.log('PASS 工作目录整卷与只读数据卷共存、只盘和完整分叉的读写隔离、暂停恢复及删除后原卷复用')

  const capable=(await nodes()).filter(n=>n.schedulable&&n.health.juicefs===true)
  if(process.env.OPENSANDBOX_TEST_VOLUME_PAIR)assert.equal(capable.length,2)
  if(!capable.length){
    await deny(volume('shared'),503)
    console.log('PASS 无 JuiceFS 节点时拒绝共享卷，未执行真实共享卷挂载')
  }else{
    const shared=await volume('shared',{poolID:capable[0].pool})
    assert.equal(shared.shareable,true)
    const peer=capable.find(n=>n.pool===shared.pool&&n.id!==shared.node)
    const spec={volumeMounts:[{name:shared.id,path:'/mnt/shared'}]}
    // 无权限或不存在的池在调度前统一返回 capacity，避免泄漏其他租户的配置。
    await deny(create({...spec,poolID:'wrong-'+suffix}),503)
    const a=await onNode(shared.node,()=>create(spec))
    await shell(a,'echo '+suffix+' > /mnt/shared/proof')
    if(peer)await mode(shared.node,'paused')
    try{
      const b=await create(spec)
      const actual=(await admin.ui('sandboxes/'+b)).node
      if(peer)assert.notEqual(actual,shared.node)
      assert.ok(capable.some(n=>n.id===actual&&n.pool===shared.pool))
      assert.equal(await shell(b,'cat /mnt/shared/proof'),suffix)
      await remove(b)
      const live=await onNode(actual,()=>create({poolID:shared.pool}))
      const endpoint='/sandboxes/'+live+'/volume-mounts'
      const specLive={name:shared.id,path:'/mnt/live/shared',readOnly:true}
      await user.api(endpoint,specLive)
      assert.equal(await shell(live,'! touch /mnt/live/shared/blocked && cat /mnt/live/shared/proof'),suffix)
      await user.api(endpoint,{...specLive,action:'detach'})
      await remove(live)
      console.log(peer?'PASS 共享卷跨节点调度与并发读回':'PASS 同节点并发挂载与读回，未执行跨节点调度')
    }finally{if(peer)await mode(shared.node,'ready')}
    const home=await onNode(shared.node,()=>create({volumeMounts:[{name:shared.id,path:'/home/user'}]}))
    assert.equal((await user.api('/sandboxes/'+home)).diskSizeMB,16)
    await deny(user.ui('volumes/'+shared.id,{sizeMB:32},'PATCH'),409)
    await user.api('/sandboxes/'+home+'/pause',{})
    await shell(a,'echo peer-'+suffix+' > /mnt/shared/while-paused')
    await user.api('/sandboxes/'+home+'/connect',{})
    assert.equal(await shell(home,'cat while-paused'),'peer-'+suffix)
    await remove(home)
    console.log('PASS 共享工作目录容量与在线变配保护，恢复不覆盖暂停期间的写入')
    // 具备共享制品和同一恢复密钥域时，再由正式排空接口验证跨节点恢复，避免把重新创建当成迁移。
    const source=(await nodes()).find(n=>n.id===shared.node)
    const domain=source.health.recoveryDomain
    if(process.env.OPENSANDBOX_TEST_VOLUME_PAIR)assert.ok(domain && peer?.health.recoveryDomain===domain)
    if(domain&&capable.some(n=>n.id!==source.id&&n.pool===shared.pool&&n.health.recoveryDomain===domain)){
      await shell(a,'echo '+suffix+' > /home/user/before-drain')
      try{
        const drained=await admin.ui('nodes/'+source.id+'/drain',
          {confirm:source.id,revision:source.revision,migrate:true,reason:'共享卷跨节点恢复验证'})
        assert.ok(drained.migrated.includes(a),JSON.stringify(drained))
        assert.notEqual((await admin.ui('sandboxes/'+a)).node,source.id)
        assert.equal(await shell(a,'cat /home/user/before-drain /mnt/shared/proof'),suffix+'\n'+suffix)
        console.log('PASS 同一实例排空迁移后工作盘和共享卷均可读取')
      }finally{await mode(source.id,'ready')}
    }else console.log('未执行共享卷迁移，需同一恢复密钥域下的两个 JuiceFS 节点')
  }
}catch(error){
  failures.push(error)
}finally{
  // 创建失败的实例仍可能占用卷。回收冲突不能掩盖首个错误，也不能阻止其余资源清理。
  const record=error=>failures.push(error)
  for(const id of sessions)await user.remove(id).catch(record)
  for(const id of volumes)await user.ui('volumes/'+id,undefined,'DELETE').catch(record)
  for(const account of [user,other,admin])await account.logout().catch(record)
}
if(failures.length)throw new AggregateError(failures,'卷验收或清理失败')
