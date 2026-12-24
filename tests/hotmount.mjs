// 两个真实 API。同一后台进程在追加挂载前打开工作盘文件，挂载后再打开卷，撤挂后续写原文件。
import {randomBytes} from 'node:crypto'
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,request,root,testReplica,until} from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const replica=await testReplica()
const cluster=process.env.OPENSANDBOX_EXECUTOR==='kubernetes'
const owner=await client(),other=await client('other')
const suffix=randomBytes(6).toString('hex')
const volumes=[],boxes=new Set()
const volume=async (u,prefix,readOnly=false)=>{
  const v=await u.ui('volumes',{name:prefix+'-'+suffix,sizeMB:16,readOnly})
  volumes.push([u,v.id])
  return v
}
const create=async options=>{
  const row=await owner.api('/sandboxes',{timeout:cluster?900:300,idleSeconds:cluster?600:240,...options})
  boxes.add(row.sandboxID)
  return Sandbox.connect(row.sandboxID,owner.opts)
}
const close=async box=>{
  await owner.remove(box.sandboxId)
  boxes.delete(box.sandboxId)
}
const fail=(r,status)=>assert.rejects(r,err=>err.status===status)
const prefix='/mnt/live/'
const path=prefix+'reports'
const endpoint=box=>'/sandboxes/'+box.sandboxId
const inspect=box=>owner.api(endpoint(box))
const change=(box,body)=>owner.api(endpoint(box)+'/volume-mounts',body)
const text=async(box,code)=>(await box.commands.run(code)).stdout.trim()
let key,checkpoint
try {
  const v=await volume(owner,'hot'),otherVolume=await volume(other,'other')
  const ro=await volume(owner,'readonly',true)
  const box=await create()
  const start=await inspect(box)
  const sid=box.sandboxId,route=endpoint(box)+'/volume-mounts'
  const spec={name:v.id,path},detach={...spec,action:'detach'}
  const op=body=>change(box,body)
  const second=body=>fetch(replica+route,{method:'POST',redirect:'error',headers:{'x-api-key':owner.opts.apiKey,'content-type':'application/json'},body:JSON.stringify(body)})
  await box.commands.run('test ! -e /mnt/live/reports && ! mkdir /mnt/live/unauthorized')
  for(const bad of ['/mnt/live','/mnt/live/','/mnt/other','/mnt/live/..','/mnt/live/a/b','/mnt/live/a/../b','/home/user','/mnt/live//b']){
    await fail(op({...spec,path:bad}),400)
  }
  await fail(op({...spec,subPath:'../'}),400)
  await fail(op({...spec,readOnly:'false'}),400)
  await fail(op({...spec,action:'force'}),400)
  await fail(op({...spec,name:otherVolume.id}),404)
  await fail(other.api(route,spec),404)
  key=await owner.ui('keys',{description:'临时挂载隔离测试',policy:{sandboxID:sid,actions:['files','lifecycle']}})
  await fail(request(route,{'x-api-key':key.secret},spec),403)
  await fail(op({...spec,expectedRevision:-1}),409)
  assert.equal((await inspect(box)).volumeMounts.length,0)
  console.log('PASS 拒绝跨租户、受限密钥、错误版本与非法路径，不遗留挂载')

  const job=await owner.ui('sandboxes/'+sid+'/tool',{type:'background',code:[
    'set -eu','exec 5>held','echo "$$" >&5','touch started',
    'while test ! -e attach;do sleep .1;done',
    'exec 6>/mnt/live/reports/record','echo "$$" >&6','touch opened',
    'while test ! -e release;do sleep .1;done','exec 6>&-','touch closed',
    'while test ! -e finish;do sleep .1;done','echo "$$" >&5','touch completed'
  ].join('\n')})
  const waitFor=file=>until(()=>box.files.exists('/home/user/'+file),file)
  await waitFor('started')
  const pid=await text(box,'cat held')
  const first=await op(spec)
  assert.ok(first.changed&&first.mount.id===v.id)
  const retry=await second({...spec,name:v.name,expectedRevision:start.revision})
  assert.equal(retry.status,200)
  assert.equal((await retry.json()).changed,false)
  await fail(op({...spec,path:prefix+'more'}),409)
  await fail(op({...spec,name:ro.id}),409)
  await fail(op({...spec,readOnly:true}),409)
  await box.commands.run('touch attach')
  await waitFor('opened')
  assert.equal(await text(box,'cat /mnt/live/reports/record'),pid)
  assert.equal((await inspect(box)).generation,start.generation)
  assert.ok((await owner.api(endpoint(box)+'/commands/'+job.pid+'/logs')).running)
  await fail(op(detach),409)
  assert.equal((await inspect(box)).volumeMounts.length,1)
  await fail(owner.ui('volumes/'+v.id,undefined,'DELETE'),409)
  await box.commands.run('touch release')
  await waitFor('closed')
  assert.ok((await op(detach)).changed)
  assert.ok(!(await op(detach)).changed)
  await box.commands.run('test ! -e /mnt/live/reports && touch finish')
  await waitFor('completed')
  assert.equal(await text(box,'cat held'),pid+'\n'+pid)
  assert.equal((await inspect(box)).generation,start.generation)
  console.log('PASS 保持原进程、原工作盘句柄与代次，运行中追加已有卷，重复提交幂等，忙时撤挂返回冲突，关闭后可撤挂')

  const peer=await create({volumeMounts:[{name:v.id,path:'/mnt/source'}]})
  assert.equal(await text(peer,'cat /mnt/source/record'),pid)
  await peer.commands.run('cd /mnt/source; mkdir scoped; echo saved >scoped/file; ln -s scoped alias')
  if(cluster){
    // Pod 间使用独立副本。写者未交还时，其它 Pod 连只读副本也不能取得。
    await fail(op(spec),409)
    await fail(op({...spec,readOnly:true}),409)
    await close(peer)
  }
  await fail(op({...spec,subPath:'alias'}),409)
  await fail(op({...spec,subPath:'missing'}),409)
  const scoped={...spec,subPath:'scoped',readOnly:true}
  await op(scoped)
  assert.equal(await text(box,'cat /mnt/live/reports/file; test ! -e /mnt/live/reports/record'), 'saved')
  await assert.rejects(box.commands.run('echo bad >/mnt/live/reports/file'))
  await assert.rejects(box.commands.run('touch /mnt/live/reports/new'))
  if(!cluster){
    await peer.commands.run('echo visible >/mnt/source/scoped/file')
    assert.equal(await text(box,'cat /mnt/live/reports/file'),'visible')
  }
  await op(detach)
  await op(spec)
  await box.commands.run('echo shared >/mnt/live/reports/update')
  if(!cluster){
    assert.equal(await text(peer,'cat /mnt/source/update'),'shared')
    await close(peer)
  }
  console.log(cluster?'PASS Pod 间写者互斥，关闭后读到前一写者数据，限制子路径和只读权限':'PASS 同节点两个授权实例双向读写可见，限制子路径，拒绝软链和只读写入')

  const extra={name:ro.id,path:prefix+'readonly'}
  const [a,b]=await Promise.all([op(extra),second(extra)])
  assert.equal(b.status,200)
  const result=await b.json()
  assert.notEqual(a.changed,result.changed)
  assert.ok(a.mount.readOnly)
  assert.equal((await inspect(box)).volumeMounts.length,2)
  await assert.rejects(box.commands.run('touch /mnt/live/readonly/blocked'))

  const access=async(mountBlocked,expectedRevision,server=root,actor=owner)=>{
    const response=await fetch(server+'/console/volumes/'+v.id+'/access',{
      method:'PATCH',headers:{...actor.login,'content-type':'application/json'},
      body:JSON.stringify({mountBlocked,expectedRevision}),redirect:'error',signal:AbortSignal.timeout(30000)})
    return {status:response.status,volume:await response.json()}
  }
  const policy=(row,blocked,revision)=>assert.deepEqual([row.id,row.mountBlocked,row.accessRevision],[v.id,blocked,revision])
  const listed=async()=>(await owner.ui('volumes')).find(item=>item.id===v.id)
  policy(await listed(),false,0)
  assert.equal((await access(true,0,replica,other)).status,404)
  const busy=await access(true,0)
  assert.deepEqual([busy.status,busy.volume.reason],[409,'volume_in_use'])
  policy(await listed(),false,0)

  // 让卷的读句柄跨过整个撤权窗口。复权后必须由同一进程从原偏移继续，不能重开文件冒充恢复。
  await owner.ui('sandboxes/'+sid+'/tool',{type:'background',code:[
    'set -eu','exec 7</mnt/live/reports/update','read -r -N 3 head <&7',
    'echo "$$ $head" >volume-reader','touch reader-ready',
    'while test ! -e resume-reader;do sleep .1;done',
    'echo "$$" >reader-pid','cat <&7 >reader-rest','exec 7<&-','touch reader-done'
  ].join('\n')})
  await waitFor('reader-ready')
  const reader=await text(box,'cat volume-reader')
  assert.match(reader,/^\d+ sha$/)
  const oldHandle={'e2b-sandbox-id':sid,'x-access-token':box.envdAccessToken}
  await box.pause()
  await fail(op(detach),409)
  assert.equal((await inspect(box)).state,'paused')
  checkpoint=await owner.api(endpoint(box)+'/snapshots',{mode:'full',retentionSeconds:900})
  assert.ok(checkpoint.volumeMounts.some(m=>m.id===v.id&&m.path===path))
  const parked=await inspect(box),quota=await owner.quota()
  assert.ok(parked.snapshotBytes>0&&parked.pauseMode==='full')

  // 两个已验证身份的 API 副本同时用初始版本停用同一卷，旧版本不能覆盖胜者。
  const race=await Promise.all([access(true,0),access(true,0,replica)])
  assert.deepEqual(race.map(r=>r.status).sort(),[200,409])
  policy(race.find(r=>r.status===200).volume,true,1)
  assert.equal((await access(false,0)).status,409)
  assert.equal((await access(false,1,replica,other)).status,404)
  policy((await access(true,1)).volume,true,1)
  policy(await listed(),true,1)
  const revoked=async job=>{
    const fault=await job
    assert.deepEqual([fault.code,fault.reason],[403,'volume_access_revoked'])
  }
  const blocked=(uri,body)=>revoked(owner.api(uri,body,'POST',{},[403]))
  await revoked(request('/files?path='+encodeURIComponent(path+'/update'),oldHandle,undefined,'GET',[403]))
  await blocked(endpoint(box)+'/connect',{})
  await blocked('/sandboxes',{templateID:checkpoint.id})
  await blocked('/sandboxes',{volumeMounts:[{name:v.id,path:'/mnt/source'}]})
  const candidate=await create()
  await blocked(endpoint(candidate)+'/volume-mounts',{...spec,readOnly:true})
  assert.equal((await inspect(candidate)).volumeMounts.length,0)
  await candidate.commands.run('test ! -e /mnt/live/reports')
  await close(candidate)
  const denied=await inspect(box),after=await owner.quota()
  for(const k of ['state','generation','snapshotBytes','computeSeconds','calls'])assert.equal(denied[k],parked[k],k)
  for(const k of ['active','sessions','cpuCount','memoryMB','diskSizeMB','snapshots'])assert.equal(after[k],quota[k],k)
  assert.equal((await owner.api('/snapshots/'+checkpoint.id)).size,checkpoint.size)
  const grant=await access(false,1,replica)
  assert.equal(grant.status,200)
  policy(grant.volume,false,2)
  policy(await listed(),false,2)
  await owner.api(endpoint(box)+'/connect',{})
  assert.equal((await inspect(box)).generation,parked.generation+1)
  await box.commands.run('touch resume-reader')
  await waitFor('reader-done')
  assert.equal(await text(box,'cat reader-pid'),reader.split(' ')[0])
  assert.equal(await text(box,'cat reader-rest'),'red')
  assert.equal(await text(box,'cat /mnt/live/reports/update'),'shared')
  await owner.api('/snapshots/'+checkpoint.id,undefined,'DELETE')
  checkpoint=null
  console.log('PASS 卷停用拒绝越权和旧版本，阻断原令牌唤醒、旧快照及新挂载，复权后原进程从卷句柄第 4 字节继续')
  await assert.rejects(box.commands.run('touch /mnt/live/readonly/blocked'))
  await op(detach)
  await op({...extra,action:'detach'})
  assert.equal((await inspect(box)).volumeMounts.length,0)
  const events=await owner.ui('events?q='+sid)
  for(const action of ['volume_attach','volume_detach']){
    assert.equal(events.filter(r=>r.action===action).length,4)
  }
  console.log('PASS 双副本并发只追加一次，卷只读策略不可放宽，暂停拒绝隐式唤醒，完整恢复重挂并再次撤挂')
} finally {
  for(const id of boxes)await owner.remove(id)
  if(checkpoint)await owner.api('/snapshots/'+checkpoint.id,undefined,'DELETE',{},[404])
  if(key)await owner.ui('keys/'+key.id,undefined,'DELETE')
  for(const [user,id] of volumes)await user.ui('volumes/'+id,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
