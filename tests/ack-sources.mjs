// J11 只读本次沙箱的 Pod 与拉取事件。禁止清节点缓存或将启动器镜像替代客体制品。
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { existsSync } from 'node:fs'
import { promisify } from 'node:util'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, request, root, save, sleep, testReplica, timed, until } from './runtime.mjs'

const env=process.env,namespace=env.OPENSANDBOX_K8S_NAMESPACE,node=env.OPENSANDBOX_NODE||'node-local'
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(namespace||'',/^[a-z0-9][a-z0-9-]{0,45}$/)
assert.match(node,/^[a-zA-Z0-9_-]+$/)
const dir=env.OPENSANDBOX_STATE+'/runs/'+env.OPENSANDBOX_NAMESPACE+'/worker/'+node
const user=await client(),other=await client('other'),second=await testReplica()
const baseline=await user.quota(),suffix=randomUUID().slice(0,8)
const report={timeUTC:new Date().toISOString(),deliveries:[],uncachedProven:false,assistedInitialization:'manual-full-snapshot'}
const live=new Set(),points=new Set(),hosts=new Map()
const deny=(job,status)=>assert.rejects(job,e=>e.status===status)
const elapsed=start=>Math.round(performance.now()-start)
const url=id=>'/sandboxes/'+id
const path=id=>'/snapshots/'+id
const archive=id=>dir+'/snapshots/'+id
const js=async(box,code)=>{
  const r=await box.runCode(code,{language:'javascript',requestTimeoutMs:120000})
  assert.equal(r.error,undefined)
  return r.text
}
let template,volume,key,warming=false
const rule=(body,method)=>user.ui('templates/'+template.id+'/prewarm',body,method)
async function close(id){
  await user.remove(id)
  live.delete(id)
}
async function post(server,uri,body,headers={}){
  const r=await fetch(server+uri,{method:'POST',redirect:'error',signal:AbortSignal.timeout(240000),
    headers:{'x-api-key':user.opts.apiKey,'content-type':'application/json',...headers},body:JSON.stringify(body)})
  assert.equal(r.status,201,uri.split('/').at(-1))
  return r.json()
}
async function create(args={},server=root){
  const result=await post(server,'/sandboxes',{templateID:template.id,timeout:900,idleSeconds:600,...args})
  live.add(result.sandboxID)
  assert.equal(result.state,'running')
  assert.equal(result.imageDigest,template.imageDigest)
  assert.equal(result.build,template.build)
  return result
}
async function kube(...args){
  const {stdout}=await promisify(execFile)(env.OPENSANDBOX_KUBECTL||'kubectl',
    ['-n',namespace,'--request-timeout=12s','get',...args,'-o','json'],{timeout:16000})
  return JSON.parse(stdout)
}
async function pod(id){
  assert.match(id,/^rl-[a-f0-9]{20}$/)
  const p=await kube('pod','opensandbox-'+id)
  assert.equal(p.metadata.namespace,namespace)
  assert.equal(p.metadata.labels['opensandbox.io/session'],id)
  assert.ok(p.metadata.uid&&p.spec.nodeName)
  const runtime=p.status.containerStatuses.find(c=>c.name==='runtime')
  assert.ok(runtime.ready&&runtime.restartCount===0)
  return p
}
async function imageEvidence(p){
  const runtime=p.spec.containers.find(c=>c.name==='runtime')
  assert.equal(runtime.imagePullPolicy,'IfNotPresent')
  const digest=runtime.image.split('@sha256:')[1]
  assert.match(digest,/^[a-f0-9]{64}$/)
  const layers=(runtime.volumeMounts||[]).filter(m=>m.name==='images').map(m=>m.subPath)
  const source=layers.length?'readonly-pvc':runtime.volumeMounts?.some(m=>m.name==='release')?'release-download':'container'
  const host=p.spec.nodeName
  if(!hosts.has(host))hosts.set(host,hosts.size+1)
  // kubelet 的 Pulled 事件也可能只是本机已有。即便确实发起拉取，也不能推断所有镜像层均未缓存。
  const out={node:hosts.get(host),containerDigest:digest,guestSource:source,containerCache:'unobserved'}
  if(layers.length){
    for(const layer of layers)assert.match(layer,/^(base|runner)\/[a-f0-9]{64}$/)
    out.layers=layers
  }
  let data
  try{data=await kube('events','--field-selector','involvedObject.uid='+p.metadata.uid)}
  catch{out.containerCache='events-unavailable';return out}
  const events=data.items.filter(e=>e.involvedObject.uid===p.metadata.uid&&
    e.involvedObject.fieldPath==='spec.containers{runtime}'&&e.reason==='Pulled')
  if(events.some(e=>/already present on machine/i.test(e.message)))out.containerCache='present'
  else if(events.some(e=>/successfully pulled image/i.test(e.message)))out.containerCache='pulled'
  return out
}
async function delivery(test,args={},server=root){
  const start=performance.now(),info=await create(args,server)
  const {layer,workerMs,prewarmMs,prewarmSeconds}=info.startup
  const row={test,layer,workerMs,deliveryMs:elapsed(start),prewarmMs,prewarmSeconds}
  assert.ok(workerMs>=0)
  const box=await Sandbox.connect(info.sandboxID,{...user.opts,timeoutMs:900000})
  const sent=performance.now()
  const output=await box.commands.run('cat prepared',{onStdout:chunk=>{
    if(chunk)row.firstOutputMs??=elapsed(start)
  }})
  assert.ok(row.firstOutputMs>=row.deliveryMs)
  row.commandToOutputMs=row.firstOutputMs-Math.round(sent-start)
  assert.match(output.stdout.trim(),/^[a-f0-9]{64}$/)
  const p=await pod(info.sandboxID)
  row.evidence=await imageEvidence(p)
  // 模板版本之外还要核对实际执行镜像和挂载的只读层，发布切换前后的样本不能混作同一制品。
  const same=report.deliveries[0]?.evidence
  if(same)for(const k of ['containerDigest','guestSource','layers'])assert.deepEqual(row.evidence[k],same[k],k)
  report.deliveries.push(row)
  return {id:info.sandboxID,info,box,boot:output.stdout,uid:p.metadata.uid}
}
async function capture(id,mode){
  const [snap,ms]=await timed(()=>user.api(url(id)+'/snapshots',{mode,retentionSeconds:1200}))
  points.add(snap.id)
  assert.match(snap.id,/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/)
  assert.equal(snap.source,id)
  assert.equal(snap.mode,mode)
  assert.equal(snap.image,template.imageDigest)
  assert.equal(snap.build,template.build)
  assert.equal(snap.volumePolicy,'reference')
  assert.equal(existsSync(archive(snap.id)+'/memory.enc'),mode==='full')
  assert.ok(existsSync(archive(snap.id)+'/work.enc'))
  return {...snap,ms}
}

async function sources(){
  const [built,buildMs]=await timed(()=>user.ui('templates',{name:'sources-'+suffix,cpuCount:.5,memoryMB:256,
    diskSizeMB:64,initCommand:'head -c 24 /dev/urandom | sha256sum | cut -c1-64 > prepared',readyCommand:'test -s prepared'}))
  template=built
  assert.equal(template.status,'ready')
  assert.match(template.imageDigest,/^[a-f0-9]{64}$/)
  Object.assign(report,{imageDigest:built.imageDigest,build:built.build,buildMs})
  // 构建试跑可能已拉取过镜像，首次交付也只能按实际观察归类。
  const first=await delivery('first-image')
  await close(first.id)
  const repeat=await delivery('repeat-image')
  await close(repeat.id)
  assert.deepEqual([first.info.startup.layer,repeat.info.startup.layer],['image','image'])
  assert.notEqual(first.boot,repeat.boot)

  // 显式制作初始化制品。捕获前没有业务调用、租户挂载或自定义环境；绝不把它记作平台自动命中。
  const [blank,seedMs]=await timed(()=>create())
  assert.equal(blank.calls,0)
  const point=await capture(blank.sandboxID,'full')
  assert.deepEqual(point.volumeMounts,[])
  const source=await Sandbox.connect(blank.sandboxID,user.opts)
  const boot=await source.files.read('prepared')
  await close(blank.sandboxID)
  const restored=await delivery('initialization',{templateID:point.id})
  assert.equal(restored.info.startup.layer,'snapshot')
  assert.equal(restored.info.sourceSnapshot,point.id)
  assert.equal(restored.boot,boot)
  report.initialization={seedMs,captureMs:point.ms,prepareMs:seedMs+point.ms,bytes:point.size}
  await close(restored.id)
  await user.api(path(point.id),undefined,'DELETE')
  points.delete(point.id)
  console.log('PASS 同制品两次按需交付，空白初始化快照在源释放后保留原初始化结果')
}

async function warmRace(){
  const ruleBody={minIdle:0,maxIdle:1,ttlSeconds:240,expectedBuild:template.build}
  const events=action=>user.ui('events?template='+template.id+'&action='+action)
  const [ready,prepareMs]=await timed(()=>rule(ruleBody))
  warming=true
  assert.equal(ready.idle,1)
  const slot=(await events('prewarm_ready'))[0].sid
  const original=await pod(slot)
  await deny(user.ui('sandboxes/'+slot+'/tool',{type:'shell',code:'touch leaked'}),404)
  await deny(other.ui('templates/'+template.id+'/prewarm'),404)
  await deny(other.api('/sandboxes',{templateID:template.id}),400)
  // 两个已核验过的 API 副本争同一空位。等待双方结束后才开始回收，避免遗留较慢的创建。
  const pair=await Promise.allSettled([delivery('race-a'),delivery('race-b',{},second)])
  for(const r of pair)if(r.status==='rejected')throw r.reason
  const both=pair.map(r=>r.value)
  assert.deepEqual(both.map(x=>x.info.startup.layer).sort(),['image','warm'])
  const hot=both.find(x=>x.id===slot),fresh=both.find(x=>x.id!==slot)
  assert.equal(hot.info.startup.layer,'warm')
  assert.ok(hot.info.startup.prewarmMs>=0&&hot.info.startup.prewarmSeconds>0)
  assert.equal(hot.uid,original.metadata.uid)
  assert.notEqual(hot.uid,fresh.uid)
  assert.notEqual(hot.boot,fresh.boot)
  assert.ok(hot.info.envdAccessToken!==fresh.info.envdAccessToken)
  await deny(request('/health',{'e2b-sandbox-id':fresh.id,'x-access-token':hot.info.envdAccessToken}),404)
  await hot.box.files.write('private-data',suffix)
  assert.equal(await fresh.box.files.exists('private-data'),false)
  assert.equal(await hot.box.files.exists('leaked'),false)
  const state=await rule()
  assert.equal(state.hits,ready.hits+1)
  assert.equal(state.idle,0)
  for(const row of both)await close(row.id)
  const [next,refillMs]=await timed(()=>rule({...ruleBody,ttlSeconds:6}))
  assert.equal(next.idle,1)
  const expiring=(await events('prewarm_ready'))[0].sid
  assert.ok(!both.some(x=>x.id===expiring))
  await until(async()=>(await events('prewarm_expired')).some(e=>e.sid===expiring),'空位到期回收',60)
  assert.equal((await rule()).idle,0)
  await rule(undefined,'DELETE')
  warming=false
  report.warm={prepareMs,hits:state.hits-ready.hits,matchedPreparedPod:true,refillMs,expired:true}
  console.log('PASS 双副本争领一次，预热交付复用原 Pod，另一个实例凭据及工作盘独立，补充空位到期释放')
}

async function partialFork(id,source){
  // 临时账号有两个运行名额。深停源后仍可从完整检查点分叉，不需要修改账号硬上限。
  await user.api(url(id)+'/pause',{mode:'full'})
  const body={count:3,mode:'full',timeout:900},headers={'idempotency-key':randomUUID()}
  const endpoint=url(id)+'/fork'
  const prior=await user.quota()
  const branches=await post(root,endpoint,body,headers)
  for(const item of branches)if(item.sandbox)live.add(item.sandbox.sandboxID)
  const view=items=>items.map(r=>r.sandbox?.sandboxID||[r.error.code,r.error.reason,r.error.metric])
  const [a,b]=view(branches)
  assert.match(a,/^rl-[a-f0-9]{20}$/)
  assert.match(b,/^rl-[a-f0-9]{20}$/)
  assert.equal(new Set([id,a,b]).size,3)
  assert.deepEqual(view(branches),[a,b,[429,'quota','active']])
  const q=await user.quota()
  for(const k of ['active','sessions'])assert.equal(q[k],prior[k]+2)
  assert.equal(q.snapshots,prior.snapshots)
  const temporary=branches[0].sandbox.sourceSnapshot
  assert.match(temporary,/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/)
  assert.equal(branches[1].sandbox.sourceSnapshot,temporary)
  assert.ok(!existsSync(archive(temporary)))
  const left=await Sandbox.connect(a,user.opts),right=await Sandbox.connect(b,user.opts)
  assert.equal(await js(left,'++branchValue'),'42')
  await left.files.write('proof','left')
  assert.equal(await js(right,'branchValue+=2'),'43')
  assert.equal(await right.files.read('proof'),suffix)
  // 释放一份运行名额再由另一副本重试。幂等结果既不能复制成功项，也不能把失败项偷偷补成成功。
  await user.api(url(a)+'/pause',{mode:'filesystem'})
  const replay=await post(second,endpoint,body,headers)
  for(const item of replay)if(item.sandbox)live.add(item.sandbox.sandboxID)
  assert.deepEqual(view(replay),view(branches))
  assert.equal(replay[0].sandbox.state,'paused')
  await deny(user.api(endpoint,{...body,count:2},'POST',headers),409)
  const replayed=await user.quota()
  assert.equal(replayed.sessions,q.sessions)
  assert.equal(replayed.active,q.active-1)
  assert.equal(replayed.snapshots,q.snapshots)
  await user.api(url(id)+'/connect',{timeout:900})
  assert.equal(await js(source,'branchValue'),'41')
  assert.equal(await source.files.read('proof'),suffix)
  await close(a)
  await close(b)
  report.fork={created:2,refused:1,metric:'active',replayUnchanged:true,temporarySnapshotRemoved:true}
  console.log('PASS 配额下分叉两项成功一项拒绝，额度恢复后跨副本同键重试无重复，内存和工作盘各自独立')
}

async function snapshots(){
  volume=await user.ui('volumes',{name:'ref-'+suffix,sizeMB:32})
  const mount={name:volume.id,path:'/mnt/data',readOnly:true}
  const ref='/mnt/data/value'
  const info=await create({volumeMounts:[mount],envVars:{TEST_TOKEN:randomUUID()}})
  const id=info.sandboxID,source=await Sandbox.connect(id,{...user.opts,timeoutMs:900000})
  assert.equal(await source.files.exists(ref),false)
  await source.files.write('proof',suffix)
  const boot=await source.files.read('prepared')
  assert.equal(await js(source,'let branchValue=41; branchValue'),'41')
  const full=await capture(id,'full'),disk=await capture(id,'filesystem')
  for(const point of [full,disk]){
    const details=await user.api(path(point.id))
    assert.equal(details.volumeMounts.length,1)
    const m=details.volumeMounts[0]
    assert.deepEqual([m.id,m.path,m.readOnly],[volume.id,mount.path,true])
    await deny(other.api(path(point.id)),404)
  }
  await partialFork(id,source)
  await source.files.write('proof','after')
  await close(id)
  await deny(user.api(url(id)),404)
  await deny(user.ui('volumes/'+volume.id,undefined,'DELETE'),409)

  // 撤掉测试 Key 对受保护环境的使用权；不篡改卷权限。仍被引用的原卷必须保留，挂载时读取最新内容。
  key=await user.ui('keys',{description:'sources-'+suffix,allowSecrets:true})
  const access={'x-api-key':key.secret}
  assert.equal((await request(path(full.id),access)).volumeMounts[0].id,volume.id)
  await user.ui('keys/'+key.id,{allowSecrets:false},'PATCH')
  const redacted=await request(path(full.id),access)
  assert.ok(redacted.restricted&&!redacted.volumeMounts)
  await deny(request('/sandboxes',access,{templateID:full.id}),403)
  await user.ui('keys/'+key.id,undefined,'DELETE')
  key=null
  const writer=await create({volumeMounts:[{...mount,readOnly:false}]})
  const editor=await Sandbox.connect(writer.sandboxID,user.opts)
  await editor.files.write(ref,'new-volume-data')
  await close(writer.sandboxID)

  const fromMemory=await delivery('full',{templateID:full.id})
  const fromDisk=await delivery('filesystem',{templateID:disk.id})
  for(const [result,point] of [[fromMemory,full],[fromDisk,disk]]){
    assert.equal(result.info.startup.layer,'snapshot')
    assert.equal(result.info.sourceSnapshot,point.id)
    assert.equal(await result.box.files.read('proof'),suffix)
    assert.equal(await result.box.files.read(ref),'new-volume-data')
  }
  assert.equal(fromMemory.boot,boot)
  assert.notEqual(fromDisk.boot,boot)
  assert.equal(await js(fromMemory.box,'branchValue'),'41')
  assert.equal(await js(fromDisk.box,'typeof branchValue==="undefined"?1:0'),'1')
  await close(fromMemory.id)
  await close(fromDisk.id)
  report.snapshots={full:{prepareMs:full.ms,bytes:full.size},filesystem:{prepareMs:disk.ms,bytes:disk.size},
    afterSourceRemoval:true,externalVolume:'reference',revokedProtectedEnvironment:true}
  console.log('PASS 删除源后完整恢复保留变量，只盘恢复重新初始化，二者引用原卷的新内容，撤权后拒绝访问受保护环境')
  // 所有恢复都成功后才缩短保留期，避免把调度时间算进测试允许的恢复窗口。
  for(const item of [full,disk]){
    const updated=await user.api(path(item.id),{retentionSeconds:60},'PATCH')
    assert.equal(updated.retentionSeconds,60)
    item.expiresAt=updated.expiresAt
  }
  return [full,disk]
}

async function expired(items){
  const deadline=Math.max(...items.map(item=>item.expiresAt))*1000
  await sleep(Math.max(0,deadline-Date.now()))
  await until(async()=>items.every(item=>!existsSync(archive(item.id)))&&
    (await user.quota()).snapshots===baseline.snapshots,'等待检查点目录和配额自动回收',90)
  for(const item of items){
    await deny(user.api(path(item.id)),404)
    await deny(user.api('/sandboxes',{templateID:item.id}),400)
    points.delete(item.id)
  }
  await user.ui('volumes/'+volume.id,undefined,'DELETE')
  assert.ok(!existsSync(dir+'/volumes/'+volume.id))
  volume=null
  report.snapshots.expired=items.length
  console.log('PASS 两份快照到期自动回收，目录和配额释放，不能重新创建，原卷可删除')
}

try{
  await sources()
  const pending=await snapshots()
  await warmRace()
  await expired(pending)
}finally{
  if(warming)await rule(undefined,'DELETE')
  for(const id of live)await close(id)
  for(const id of points)await user.api(path(id),undefined,'DELETE',{},[404])
  if(key)await user.ui('keys/'+key.id,undefined,'DELETE')
  if(volume)await user.ui('volumes/'+volume.id,undefined,'DELETE')
  if(template)await user.ui('templates/'+template.id,undefined,'DELETE')
  const after=await user.quota()
  for(const k of ['active','sessions','cpuCount','memoryMB','diskSizeMB','volumes','volumeMB','keys','snapshots','templates'])
    assert.equal(after[k],baseline[k],k)
  await Promise.all([user.logout(),other.logout()])
  save('ack-sources',report)
}
console.log('ACK',JSON.stringify(report))
