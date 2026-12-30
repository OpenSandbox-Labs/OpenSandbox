// 第二个 Worker 仅持分发公钥。在线从空盘回源，离线只安装本轮需要的签名文件。
import {execFileSync,spawn} from 'node:child_process'
import {createHash,randomBytes} from 'node:crypto'
import {once} from 'node:events'
import {constants,copyFileSync,existsSync,mkdirSync,mkdtempSync,readFileSync,renameSync,rmSync,statSync,symlinkSync,writeFileSync} from 'node:fs'
import {createServer} from 'node:net'
import {createServer as httpServer,request} from 'node:http'
import {request as secureRequest} from 'node:https'
import {dirname,join,resolve} from 'node:path'
import {assert,client,save,until} from './runtime.mjs'

const env=process.env,ns=env.OPENSANDBOX_NAMESPACE,source=env.OPENSANDBOX_NODE||'node-local'
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR||'local','local')
const state=resolve(env.OPENSANDBOX_STATE),bin='./target/debug/opensandbox'
const [tenant,other,admin]=await Promise.all([client(),client('other'),client('admin')])
const team=(await tenant.ui('me')).team
const name='cache-'+randomBytes(5).toString('hex'),target=name+'-b'
const tmp=mkdtempSync(join(state,'runs',ns,'image-cache-'))
const workerDir=(base,node)=>join(base,'runs',ns,'worker',node)
const dirs=[workerDir(state,source),workerDir(tmp,target)]
const command=(...args)=>execFileSync(bin,args,{encoding:'utf8',timeout:120000}).trim()
const sourceCache=env.OPENSANDBOX_DISTRIBUTION_DIR||join(state,'distribution')
const targetCache=join(tmp,'distribution')
const workerEnv={...env,OPENSANDBOX_STATE:tmp,OPENSANDBOX_CONFIG_DIR:tmp,OPENSANDBOX_NODE:target,
  OPENSANDBOX_XFS_ROOT:join(tmp,'xfs'),
  OPENSANDBOX_REMOTE_WORKER:'1',OPENSANDBOX_DISTRIBUTION_MODE:'local',OPENSANDBOX_DISTRIBUTION_DIR:targetCache,
  OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:env.OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY||'/etc/opensandbox/distribution.pub'}
delete workerEnv.OPENSANDBOX_DISTRIBUTION_SIGNING_KEY
delete workerEnv.OPENSANDBOX_JUICEFS_ROOT
function install(scope,image){
  const manifest=JSON.parse(command('distribution','verify',scope,image).split('\n').at(-1))
  assert.equal(manifest.image,image)
  assert.equal(manifest.scope,scope)
  const files=['metadata/'+manifest.metadata+'.cfs',...manifest.packs.flatMap(p=>['verity/'+p.verity+'.verity','packs/'+p.id+'.erofs']),
    'manifests/'+image+'.json']
  for(const path of files){
    const file=join('scoped',scope,path),to=join(targetCache,file)
    mkdirSync(dirname(to),{recursive:true,mode:0o700})
    if(!existsSync(to))copyFileSync(join(sourceCache,file),to,constants.COPYFILE_FICLONE)
  }
}
const nodes=async()=> (await admin.ui('pools')).flatMap(p=>p.nodes)
const original=(await nodes()).find(n=>n.id===source)
const setMode=async (mode,id=source)=>admin.ui('nodes/'+id,{mode,reason:'镜像缓存跨节点验收',
  revision:(await nodes()).find(n=>n.id===id).revision},'PATCH')
async function idle(roots){
  assert.deepEqual(await tenant.api('/sandboxes'),[])
  for(const root of roots){
    const instances=execFileSync('.cache/runsc',['--root='+join(root,'runsc'),'list','--format=json'],{encoding:'utf8'})
    assert.equal((JSON.parse(instances)||[]).length,0,'镜像预热不应创建运行实例')
  }
  const {sessions,active,cpuCount,memoryMB,diskSizeMB,concurrency,templates}=await tenant.quota()
  return {sessions,active,cpuCount,memoryMB,diskSizeMB,concurrency,templates}
}
let proxy,originReads=0,archiveReads=0,worker,digest,template,sid,paused=false,approved=false
try{
  const src=join(tmp,'src'),layout=join(tmp,'layout')
  mkdirSync(join(src,'app'),{recursive:true})
  writeFileSync(join(src,'app','proof'),name)
  digest=command('oci-pack',src,layout)
  await admin.ui('artifacts',{name,team,digest})
  approved=true
  const published=JSON.parse(command('oci-import',team,digest,layout).split('\n').at(-1))
  const {artifact,scope,image}=published
  assert.equal(scope,createHash('sha256').update(team).digest('hex'))
  assert.equal(image,createHash('sha256').update(JSON.stringify(['oci-app-v1',scope,artifact])).digest('hex'))
  assert.ok(!('archiveSha' in published))
  rmSync(src,{recursive:true})
  rmSync(layout,{recursive:true})
  const caches=[sourceCache,targetCache].map(dir=>join(dir,'scoped',scope))
  const [originalFile,file]=caches.map(dir=>join(dir,'roots',image,'app','proof'))
  const [originalIndex,index]=caches.map(dir=>join(dir,'manifests',image+'.json'))
  const oldLayer=join(state,'runs',ns,'oci',artifact.layers[0].diffId.slice(7))
  assert.ok(!existsSync(oldLayer),'导入遗留了全局层目录')
  const r=await tenant.ui('templates',{name,cpuCount:0.5,artifactDigest:digest})
  template='templates/'+r.id
  assert.equal(r.status,'ready',r.lastError)
  const path=template+'/image-cache',expectedBuild=r.build
  const rule=(mode,replicas=2)=>({mode,replicas,expectedBuild,poolID:''})
  const configure=(...args)=>tenant.ui(path,rule(...args))
  const wait=(mode,count)=>until(async()=>{
    const s=await tenant.ui(path)
    if(s.mode!==mode||s.desired!==count||s.ready!==count)return
    assert.equal(s.build,expectedBuild)
    assert.equal(s.digest,digest)
    const ready=s.nodes.filter(n=>n.status==='ready')
    assert.equal(ready.length,count)
    assert.equal(new Set(ready.map(n=>n.node)).size,count)
    return s
  },mode+' 达到 '+count+' 个镜像副本',60)
  for(const [body,method] of [[undefined,'GET'],[rule('all'),'POST'],[{expectedBuild},'DELETE']]){
    await assert.rejects(other.ui(path,body,method),e=>e.status===404||e.status===403)
  }
  const before=await idle([dirs[0]])
  await assert.rejects(tenant.ui(path,{...rule('all'),expectedBuild:'stale'}),e=>e.status===409)
  await assert.rejects(configure('replicas',0),e=>e.status===400)
  await Promise.all([configure('all'),configure('all')])
  assert.equal((await wait('all',1)).nodes.find(n=>n.status==='ready').node,source)
  assert.ok(!existsSync(caches[1]))
  // 新节点注册后只轮询读接口，不再次下发规则，证明后台自动补齐。
  const probe=createServer()
  probe.listen(0,'127.0.0.1')
  await once(probe,'listening')
  const port=probe.address().port
  await new Promise(done=>probe.close(done))
  const config=env.OPENSANDBOX_CONFIG_DIR||state
  const credentials=['worker.key','session.key']
  if(!env.OPENSANDBOX_DATABASE_URL)credentials.push(existsSync(join(config,'database-url'))?'database-url':'pg-user')
  if(!env.OPENSANDBOX_REDIS_URL)credentials.push(existsSync(join(config,'redis-url'))?'redis-url':'redis-token')
  if(env.OPENSANDBOX_ARTIFACT_ENDPOINT) credentials.push('artifact-access','artifact-secret')
  for(const key of credentials)
    writeFileSync(join(tmp,key),readFileSync(join(config,key)),{mode:0o600})
  if(env.OPENSANDBOX_ARTIFACT_ENDPOINT){
    const upstream=new URL(env.OPENSANDBOX_ARTIFACT_ENDPOINT)
    const forward=upstream.protocol==='https:'?secureRequest:request
    // 仅统计第二个 Worker 对本次应用签名清单的 GET，另核对未访问旧 OCI 对象。
    proxy=httpServer((req,res)=>{
      if(req.method==='GET'&&req.url.endsWith('/distribution/v2/'+scope+'/manifests/'+image+'.json'))originReads++
      if(req.url.includes('/oci/'))archiveReads++
      const transfer=forward(upstream,{path:req.url,method:req.method,headers:req.headers},reply=>{
        res.writeHead(reply.statusCode,reply.headers)
        reply.pipe(res)
      })
      transfer.on('error',()=>res.destroy())
      req.pipe(transfer)
    })
    proxy.listen(0,'127.0.0.1')
    await once(proxy,'listening')
    workerEnv.OPENSANDBOX_ARTIFACT_ENDPOINT='http://127.0.0.1:'+proxy.address().port
  }else{
    const base=readFileSync('.cache/image','utf8').trim()
    install('public',base)
    const desktop=join('.cache/desktop',base)
    if(existsSync(desktop))install('public',readFileSync(desktop,'utf8').trim())
    if(r.imageDigest!==base)install(scope,r.imageDigest)
    install(scope,image)
  }
  execFileSync('bash',['deploy/volumes.sh','xfs'],{env:workerEnv,stdio:'inherit'})
  worker=spawn(bin,['worker'],{env:{...workerEnv,OPENSANDBOX_WORKER_PORT:String(port),OPENSANDBOX_POOL_ID:original.pool},stdio:'inherit'})
  await until(async()=>{
    assert.equal(worker.exitCode,null,'第二个 Worker 提前退出')
    return (await nodes()).some(n=>n.id===target&&n.online&&n.schedulable)
  },'新执行节点注册',120)
  const all=await wait('all',2)
  assert.deepEqual(all.nodes.filter(n=>n.status==='ready').map(n=>n.node).sort(),[source,target].sort())
  assert.equal(all.nodes.find(n=>n.node===source).hit,true)
  assert.equal(all.nodes.find(n=>n.node===target).hit,false)
  await until(async()=>{
    const workers=await nodes()
    return [source,target].every(id=>{
      const p=workers.find(n=>n.id===id).health.placement
      assert.ok(!p.images.includes(image)&&!p.imports.includes(image),'私有制品误入公共摘要列表')
      return p.privateImages.includes(scope+'/'+image)
    })
  },'两个节点按工作区上报签名应用视图',30)
  await assert.rejects(tenant.ui('templates',{name:name+'-as-root',imageDigest:image}),e=>e.status===400)
  assert.ok(dirs.every(dir=>!existsSync(join(dir,'oci'))),'Worker 不应创建应用目录副本')
  assert.equal(readFileSync(originalFile,'utf8'),name)
  assert.equal(readFileSync(file,'utf8'),name)
  assert.throws(()=>writeFileSync(file,'corrupt'),e=>e.code==='EROFS','文件视图必须只读')
  const identity=path=>{const {dev,ino}=statSync(path);return [dev,ino]}
  assert.notDeepEqual(identity(originalIndex),identity(index))
  if(proxy)assert.ok(originReads>0,'在线空盘节点必须读取当前工作区的签名清单')
  assert.equal(archiveReads,0)
  const initialReads=originReads
  const inode=statSync(file).ino
  await configure('all')
  await wait('all',2)
  assert.equal(statSync(file).ino,inode)
  assert.equal(originReads,initialReads)
  // 就算链接目标是同一工作区的正确签名，也不允许绕过独立的缓存边界。
  const backup=join(tmp,'saved.json')
  const runtime=join('scoped',r.imageDigest===original.image?'public':scope,'manifests',r.imageDigest+'.json')
  for(const [local,verified,label] of [[index,originalIndex,'应用制品'],
      [join(targetCache,runtime),join(sourceCache,runtime),'基础镜像']]){
    renameSync(local,backup)
    try{
      symlinkSync(verified,local)
      await configure('replicas',2)
      await until(async()=> (await tenant.ui(path)).nodes.some(n=>n.node===target&&n.status==='failed'&&!n.hit&&n.error.includes(label)),
        label+'命中时仍拒绝签名清单链接',60)
    }finally{renameSync(backup,local)}
    await configure('all')
    assert.ok((await wait('all',2)).nodes.every(n=>n.hit))
  }
  assert.equal(readFileSync(file,'utf8'),name)
  console.log('PASS 仅持公钥的节点挂载独立签名视图，拒绝链接，恢复有效清单后预热成功')
  await configure('replicas',1)
  const selected=(await wait('replicas',1)).nodes.find(n=>n.status==='ready').node
  // 两个节点均有余量时，只有一个副本就绪，优先派给该节点。
  assert.deepEqual(await idle(dirs),before)
  const first=await tenant.api('/sandboxes',{templateID:r.id,timeout:180})
  sid=first.sandboxID
  assert.equal((await admin.ui('sandboxes/'+sid)).node,selected)
  assert.equal(first.startup.imageCache,'hit')
  await tenant.remove(sid)
  sid=null
  await configure('replicas',2)
  await wait('replicas',2)
  assert.deepEqual(await idle(dirs),before)
  console.log('PASS 跨租户拒绝、新节点自动预热、重复配置复用、指定副本数与零实例零增量配额')
  await setMode('paused')
  paused=true
  const box=await tenant.api('/sandboxes',{templateID:r.id,expectedArtifactDigest:digest,timeout:180})
  sid=box.sandboxID
  assert.equal((await admin.ui('sandboxes/'+sid)).node,target)
  assert.equal(box.startup.imageCache,'hit')
  const result=await tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'cat /app/proof'})
  assert.equal(result.exitCode,0)
  assert.equal(Buffer.from(result.stdout,'base64').toString(),name)
  await tenant.remove(sid)
  sid=null
  // 本机已有挂载，启动仍需重新验签，不能依赖缓存规则的 ready 状态。
  renameSync(index,backup)
  try{
    writeFileSync(index,'{}')
    await assert.rejects(tenant.api('/sandboxes',{templateID:r.id,timeout:180}),e=>e.status===503)
  }finally{renameSync(backup,index)}
  const repaired=await tenant.api('/sandboxes',{templateID:r.id,timeout:180})
  sid=repaired.sandboxID
  assert.equal(repaired.startup.imageCache,'hit')
  assert.equal(readFileSync(file,'utf8'),name)
  await configure('smart')
  const smart=await wait('smart',1)
  assert.equal(smart.nodes.find(n=>n.status==='ready').node,target)
  assert.equal(readFileSync(file,'utf8'),name)
  await tenant.ui(path,{expectedBuild},'DELETE')
  await new Promise(done=>setTimeout(done,4200))
  const live=await tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'cat /app/proof'})
  assert.equal(Buffer.from(live.stdout,'base64').toString(),name)
  assert.ok(existsSync(file))
  await tenant.remove(sid)
  sid=null
  const after=await tenant.ui(path)
  assert.equal(after.mode,'off')
  assert.equal(after.ready,0)
  assert.ok(!existsSync(oldLayer))
  // 两台节点各一个实例，无显式缓存规则。按同模板活跃实例亲和排序，应胜过节点名。
  const active=[]
  try{
    const place=async(templateID,node,owner=tenant)=>{
      const {sandboxID}=await owner.api('/sandboxes',{templateID,timeout:180})
      active.push([owner,sandboxID])
      assert.equal((await admin.ui('sandboxes/'+sandboxID)).node,node)
    }
    await place('base',target,other)
    await setMode(original.mode)
    paused=false
    await setMode('paused',target)
    try{await place(r.id,source)}finally{await setMode('ready',target)}
    await place(r.id,source)
    console.log('PASS 同分片同负载时复用同工作区同模板版本的活动节点')
  }finally{
    for(const [owner,id] of active)await owner.remove(id)
  }
  await configure('all')
  await wait('all',2)
  await admin.ui('artifacts',{team,digest},'DELETE')
  approved=false
  assert.equal((await tenant.ui(path)).ready,0)
  await assert.rejects(configure('all'),e=>e.status===409)
  await assert.rejects(tenant.api('/sandboxes',{templateID:r.id}),e=>e.status===409)
  assert.equal(archiveReads,0)
  save('image-cache',{manifestReads:proxy?originReads:null,archiveReads:proxy?archiveReads:null,digest,all:all.nodes,
    smart:smart.desired,startup:box.startup.imageCache,usage:before})
  console.log('PASS 源节点停调后新节点命中并读取应用文件、损坏时拒绝、智能模式保留一份、关闭预热不影响在用挂载')
}finally{
  try{
    if(sid)await tenant.remove(sid)
    if(paused)await setMode(original.mode)
    if(template)await tenant.ui(template,undefined,'DELETE')
    if(approved)await admin.ui('artifacts',{team,digest},'DELETE')
  }finally{
    if(worker&&worker.exitCode===null&&worker.signalCode===null){
      const done=once(worker,'exit')
      worker.kill('SIGTERM')
      await done
    }
    proxy?.close()
    await Promise.all([tenant,other,admin].map(t=>t.logout()))
    // 只清理本轮独占的第二个 Worker。挂载尚在时不能递归删除它的缓存目录。
    execFileSync('bash',['deploy/volumes.sh','unmount'],{env:workerEnv,stdio:'inherit'})
    if(worker&&existsSync(targetCache))execFileSync('bash',['tests/worker-clean.sh'],{env:workerEnv,stdio:'inherit'})
    rmSync(tmp,{recursive:true,force:true})
  }
}
