// 只复用控制面数据库和测试密钥。第二个 Worker 使用空白状态目录，无法靠共享 OCI 目录命中。
import {execFileSync,spawn} from 'node:child_process'
import {createHash,randomBytes} from 'node:crypto'
import {once} from 'node:events'
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,statSync,writeFileSync} from 'node:fs'
import {createServer} from 'node:net'
import {join,resolve} from 'node:path'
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
const command=(...args)=>execFileSync(bin,args,{encoding:'utf8',timeout:30000}).trim()
const nodes=async()=> (await admin.ui('pools')).flatMap(p=>p.nodes)
const original=(await nodes()).find(n=>n.id===source)
const setMode=async mode=>admin.ui('nodes/'+source,{mode,reason:'镜像缓存跨节点验收',
  revision:(await nodes()).find(n=>n.id===source).revision},'PATCH')
async function idle(roots){
  assert.deepEqual(await tenant.api('/sandboxes'),[])
  for(const root of roots){
    const instances=execFileSync('.cache/runsc',['--root='+join(root,'runsc'),'list','--format=json'],{encoding:'utf8'})
    assert.equal((JSON.parse(instances)||[]).length,0,'镜像预热不应创建运行实例')
  }
  const {sessions,active,cpuCount,memoryMB,diskSizeMB,concurrency,templates}=await tenant.quota()
  return {sessions,active,cpuCount,memoryMB,diskSizeMB,concurrency,templates}
}
let worker,digest,template,sid,paused=false,approved=false
try{
  const src=join(tmp,'src'),layout=join(tmp,'layout')
  mkdirSync(join(src,'app'),{recursive:true})
  writeFileSync(join(src,'app','proof'),name)
  digest=command('oci-pack',src,layout)
  await admin.ui('artifacts',{name,team,digest})
  approved=true
  const {artifact,archiveSha}=JSON.parse(command('oci-import',team,digest,layout).split('\n').at(-1))
  if(env.OPENSANDBOX_ARTIFACT_ENDPOINT){
    assert.match(archiveSha,/^[a-f0-9]{64}$/)
    const owner=createHash('sha256').update(team).digest('hex')
    command('artifact','get',`oci/${owner}/${archiveSha}`,join(tmp,'archive'),archiveSha)
  }else assert.equal(archiveSha,null)
  rmSync(src,{recursive:true})
  rmSync(layout,{recursive:true})
  const caches=dirs.map(dir=>join(dir,'oci',digest.slice(7)))
  const file=join(caches[1],artifact.layers[0].diffId.slice(7),'proof')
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
  const credentials=['pg-user','redis-token','worker.key','session.key']
  if(env.OPENSANDBOX_ARTIFACT_ENDPOINT) credentials.push('artifact-access','artifact-secret')
  for(const key of credentials)
    writeFileSync(join(tmp,key),readFileSync(join(state,key)),{mode:0o600})
  worker=spawn(bin,['worker'],{env:{...env,OPENSANDBOX_STATE:tmp,OPENSANDBOX_CONFIG_DIR:tmp,
    OPENSANDBOX_NODE:target,OPENSANDBOX_WORKER_PORT:String(port),OPENSANDBOX_POOL_ID:original.pool},stdio:'inherit'})
  await until(async()=>{
    assert.equal(worker.exitCode,null,'第二个 Worker 提前退出')
    return (await nodes()).some(n=>n.id===target&&n.online&&n.schedulable)
  },'新执行节点注册')
  const all=await wait('all',2)
  assert.deepEqual(all.nodes.filter(n=>n.status==='ready').map(n=>n.node).sort(),[source,target].sort())
  assert.equal(readFileSync(file,'utf8'),name)
  const inode=statSync(file).ino
  await configure('all')
  await wait('all',2)
  assert.equal(statSync(file).ino,inode)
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
  console.log('PASS 跨租户拒绝、空盘新节点自动同步、重复配置复用、指定副本数与零实例零增量配额')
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
  // 篡改分发副本后，下一次启动必须先修复，不能把损坏文件交给客户。
  writeFileSync(file,'corrupt')
  const repaired=await tenant.api('/sandboxes',{templateID:r.id,timeout:180})
  sid=repaired.sandboxID
  assert.equal(repaired.startup.imageCache,'pull')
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
  await until(async()=> (await tenant.ui(path)).mode==='off'&&caches.every(p=>!existsSync(p)),'关闭规则后回收两端镜像副本',60)
  assert.equal(readFileSync(join(state,'runs',ns,'oci',artifact.layers[0].diffId.slice(7),'proof'),'utf8'),name)
  save('image-cache',{digest,all:all.nodes,smart:smart.desired,startup:box.startup.imageCache,usage:before})
  console.log('PASS 源节点停调后新节点命中并读取应用文件、损坏后修复、智能模式保留一份、在用保护、关闭后物理回收')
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
    rmSync(tmp,{recursive:true,force:true})
    await Promise.all([tenant,other,admin].map(t=>t.logout()))
  }
}
