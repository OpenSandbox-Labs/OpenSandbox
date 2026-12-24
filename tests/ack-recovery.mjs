// 仅在本次临时 schema 验证真正的进程失联、热变配、缩零和异机恢复。禁止操作共享控制器或现有业务 Pod。
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, realpathSync, renameSync, writeFileSync } from 'node:fs'
import { createHash, randomUUID } from 'node:crypto'
import { assert, client, root, save, sleep, timed, until } from './runtime.mjs'
import { Sandbox } from '@e2b/code-interpreter'

const env=process.env
const ns=env.OPENSANDBOX_K8S_NAMESPACE
const node=env.OPENSANDBOX_NODE||'node-local'
const path=env.OPENSANDBOX_STATE+'/runs/'+env.OPENSANDBOX_NAMESPACE
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(ns||'',/^[a-z0-9][a-z0-9-]{0,45}$/)
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(node,/^[a-zA-Z0-9_-]+$/)
assert.equal(existsSync(path+'/systemd'),false)
const user=await client()
const other=await client('other')
const admin=await client('admin')
const before=await user.quota()
const report={timeUTC:new Date().toISOString(),crossNodeRequested:env.OPENSANDBOX_K8S_SPREAD_RESTORE==='1',rejections:{}}
const small={cpuCount:1,memoryMB:256,diskSizeMB:64}
const large={cpuCount:1.25,memoryMB:768,diskSizeMB:256}
const marker=randomUUID()
const sha=data=>createHash('sha256').update(data).digest('hex')
const allocated=['sessions','active','cpuCount','memoryMB','diskSizeMB','volumes','volumeMB','snapshots']
let sid,box,volume,down=false
const api=()=>'/sandboxes/'+sid
const inspect=()=>user.ui('sandboxes/'+sid)
const run=async code=>{
  const result=await box.runCode(code,{language:'javascript',timeoutMs:220000,requestTimeoutMs:230000})
  assert.equal(result.error,undefined)
  return result.text
}
const measure=async(name,fn)=>{
  const [v,ms]=await timed(fn)
  report[name+'Ms']=ms
  return v
}
function kube(resource,args) {
  const out=execFileSync(env.OPENSANDBOX_KUBECTL||'kubectl',['-n',ns,'--request-timeout=12s','get',resource,...args,'-o','json'],
    {timeout:16000,encoding:'utf8',stdio:['ignore','pipe','pipe']})
  return JSON.parse(out)
}
function pod(active=true) {
  const items=kube('pods',['-l','app.kubernetes.io/name=opensandbox-sandbox,opensandbox.io/session='+sid]).items
  assert.equal(items.length,Number(active))
  if(!active)return
  const p=items[0]
  assert.equal(p.metadata.namespace,ns)
  assert.equal(p.metadata.name,'opensandbox-'+sid)
  assert.equal(p.metadata.labels['opensandbox.io/session'],sid)
  assert.equal(p.status.phase,'Running')
  assert.equal(p.spec.automountServiceAccountToken,false)
  assert.ok(!p.spec.hostNetwork&&!p.spec.hostPID&&!p.spec.hostIPC)
  assert.ok(!p.spec.volumes?.some(v=>v.hostPath))
  const c=p.status.containerStatuses[0]
  assert.equal(c.name,'runtime')
  assert.equal(c.restartCount,0)
  assert.ok(c.ready && c.containerID && p.metadata.uid)
  const host=kube('node',[p.spec.nodeName])
  assert.equal(host.metadata.labels['opensandbox.io/runtime'],'gvisor')
  assert.ok(host.spec.providerID&&host.metadata.uid)
  return {uid:p.metadata.uid,container:c.containerID,node:host.metadata.uid,provider:host.spec.providerID,
    zone:host.metadata.labels['topology.kubernetes.io/zone'],resources:c.resources,
    generation:Number(p.metadata.labels['opensandbox.io/generation']),hostname:p.spec.nodeName,
    required:p.spec.affinity?.nodeAffinity?.requiredDuringSchedulingIgnoredDuringExecution?.nodeSelectorTerms}
}
const shape=(row,desired)=>{
  for(const k of Object.keys(desired))assert.equal(row.actual[k],desired[k])
}
const same=(a,b,req)=>{
  assert.ok(a.container===b.container&&a.uid===b.uid&&a.node===b.node,'原地操作不能替换容器')
  const cpu=req.cpuCount===1?'1':'1250m'
  for(const r of [b.resources.requests,b.resources.limits]){
    assert.equal(r.cpu,cpu)
    assert.equal(r.memory,req.memoryMB+'Mi')
  }
}
function startWorker(){
  execFileSync('./target/debug/opensandbox',['worker-up'],{stdio:'inherit',timeout:90000})
  down=false
}
async function restart(expected='running'){
  // 先逐项比对专用空间、进程启动时刻和当前构建，避免 PID 复用误杀。
  const [raw,tick]=readFileSync(path+'/worker-'+node+'.pid','utf8').trim().split(' ')
  const pid=Number(raw)
  assert.ok(Number.isInteger(pid)&&pid>1)
  const dir='/proc/'+pid+'/'
  assert.equal(realpathSync(dir+'cwd'),process.cwd())
  assert.equal(realpathSync(dir+'exe'),realpathSync('./target/debug/opensandbox'))
  assert.equal(readFileSync(dir+'cmdline','utf8').split('\0')[1],'worker')
  const names=readFileSync(dir+'environ','utf8').split('\0')
  assert.ok(names.includes('OPENSANDBOX_NAMESPACE='+env.OPENSANDBOX_NAMESPACE)&&names.includes('OPENSANDBOX_STATE='+env.OPENSANDBOX_STATE))
  const stat=()=>readFileSync(dir+'stat','utf8').split(') ').at(-1).split(' ')
  assert.equal(stat()[19],tick)
  process.kill(pid,'SIGKILL')
  down=true
  await until(()=>{
    try{const s=stat();return s[0]==='Z'||s[19]!==tick}catch(e){if(e.code==='ENOENT')return true;throw e}
  },'等待测试控制器退出')
  startWorker()
  await until(async()=>{
    try{return (await inspect()).state===expected}catch(e){if([409,502,503].includes(e.status))return false;throw e}
  },'等待新控制器接管',45)
}
// 旧调用方的完整分片先到，提交指令在新一代接手后才到。空目标避免文件版本冲突掩盖代次错误。
async function delayedUpload(generation){
  const target='/home/user/late-commit'
  const payload=Buffer.from(marker)
  const base=api()+'/file-uploads'
  const upload=await user.api(base,{path:target,size:payload.length,sha256:sha(payload),expiresIn:900})
  const uri=base+'/'+upload.id
  const sent=await fetch(root+uri+'?offset=0',{method:'PUT',headers:{'x-api-key':user.opts.apiKey},
    body:payload,redirect:'error',signal:AbortSignal.timeout(15000)})
  assert.equal(sent.status,200)
  await sent.text()
  return async next=>{
    const commit=(expectedGeneration,allowed=[])=>user.api(uri+'/commit',{expectedGeneration},'POST',{},allowed)
    const stale=await commit(generation,[409])
    assert.equal(stale.code,409)
    assert.equal(stale.reason,'conflict')
    assert.match(stale.message,/代次/)
    assert.equal((await user.api(uri)).offset,payload.length)
    assert.equal(await box.files.exists(target),false)
    assert.ok((await commit(next)).version)
    assert.equal(await box.files.read(target),marker)
    await assert.rejects(commit(next),e=>e.status===409)
    report.lateCommit={from:generation,to:next,rejected:stale.code,retainedBytes:payload.length}
    console.log('PASS 旧代迟到提交被拒绝且不消费分片，新代重新确认后只写入一次')
  }
}
const worker=path+'/worker/'+node
const sessionDir=()=>worker+'/'+sid
const snapshot=()=>sessionDir()+'/snapshot/'
const fingerprint=()=>['manifest','work.enc','memory.enc'].map(name=>sha(readFileSync(snapshot()+name)))
async function oneRunning(){
  const q=await user.quota()
  for(const [k,used] of Object.entries({sessions:1,active:1,...small,volumes:1,volumeMB:32,snapshots:0}))
    assert.equal(q[k],before[k]+used,k)
}
async function rejectedWake(name,code,reason,message){
  const events=()=>user.ui('events?q='+sid+'&action=restore_begin,restore_failed')
  const cold=await inspect(),quota=await user.quota(),prior=await events(),saved=fingerprint()
  assert.equal(cold.state,'paused')
  assert.equal(cold.pauseMode,'full')
  const fault=await user.api(api()+'/connect',{},'POST',{},[code])
  assert.equal(fault.code,code,name)
  assert.equal(fault.reason,reason,name)
  assert.match(fault.message,message)
  pod(false)
  assert.ok(!existsSync(sessionDir()+'/active')&&!existsSync(sessionDir()+'/ack-volumes'))
  assert.deepEqual(fingerprint(),saved,'失败不得吞掉或重写检查点')
  const after=await inspect()
  for(const k of ['sandboxID','state','pauseMode','generation','snapshotBytes','imageDigest','calls','computeSeconds','deadline','expiresAt'])
    assert.equal(after[k],cold[k],name+' '+k)
  const returned=await until(async()=>{
    const q=await user.quota()
    return q.concurrency===quota.concurrency&&q
  },'失败请求归还并发')
  for(const k of allocated)assert.equal(returned[k],quota[k],name+' '+k)
  // 停调和挂载停用都在准入前拒绝。已准入的单次尝试最多占一次滚动开机额度，不能重复计入或产生运行时长。
  const admitted=!['capacity','volume_access_revoked'].includes(reason)
  const delta=(await events()).filter(e=>!prior.some(p=>p.seq===e.seq))
  assert.deepEqual(delta.map(e=>e.action),admitted?['restore_failed','restore_begin']:[])
  if(admitted)assert.equal(delta[0].rid,delta[1].rid)
  assert.ok(returned.coresPerMinute<=quota.coresPerMinute+(admitted?small.cpuCount:0))
  report.rejections[name]={code,reason,generation:after.generation,computeSeconds:after.computeSeconds,
    activeQuotaReturned:true,checkpointUnchanged:true,restoreAttempts:delta.length/2,
    coresBefore:quota.coresPerMinute,coresAfter:returned.coresPerMinute}
}
async function unavailableTarget(){
  // 只停调当前临时 schema 的 OpenSandbox 执行端，不修改 Kubernetes Node 或共享资源池。
  const pool=(await admin.ui('pools')).find(p=>p.id==='pool-local')
  assert.equal(pool.kind,'kubernetes')
  const controller=pool.nodes.find(n=>n.id===node)
  assert.equal(controller.mode,'ready')
  const change=(mode,revision)=>admin.ui('nodes/'+node,{mode,revision,reason:'换机恢复准入验收'},'PATCH')
  const paused=await change('paused',controller.revision)
  try{
    await rejectedWake('targetUnavailable',503,'capacity',/调度/)
  }finally{
    await change('ready',paused.revision)
  }
  const root=worker+'/volumes/'+volume.id
  const saved=root+'/saved',held=saved+'.hold-'+marker
  assert.ok(!existsSync(root+'/dirty')&&!existsSync(root+'/prior'))
  assert.equal(readFileSync(saved+'/proof','utf8'),marker)
  await assert.rejects(user.ui('volumes/'+volume.id,undefined,'DELETE'),e=>e.status===409)
  // 保存完整检查点后撤权，跨节点连接不得恢复旧授权。重新允许后继续用原卷做缺失与恢复验证。
  const access=(mountBlocked,expectedRevision)=>user.ui('volumes/'+volume.id+'/access',{mountBlocked,expectedRevision},'PATCH')
  const blocked=await access(true,0)
  try{
    await rejectedWake('revokedVolume',403,'volume_access_revoked',/停用挂载/)
    assert.equal(readFileSync(saved+'/proof','utf8'),marker)
  }finally{
    await access(false,blocked.accessRevision)
  }
  console.log('PASS 完整暂停后停用卷，旧授权恢复在扣额前被拒，原卷与检查点不变')
  renameSync(saved,held)
  try{
    await rejectedWake('missingVolume',409,'conflict',/存储卷缺少最新数据/)
    assert.ok(!existsSync(saved),'禁止以空卷替代缺失的副本')
  }finally{
    renameSync(held,saved)
  }
  console.log('PASS 停调与缺失卷均拒绝恢复，保留完整检查点，未生成空卷或增加计算时长')
}
async function damagedCopies(){
  const manifest=JSON.parse(readFileSync(snapshot()+'manifest','utf8'))
  assert.equal(manifest.sid,sid)
  assert.equal(manifest.generation,(await inspect()).generation)
  assert.ok(manifest.format===4&&manifest.memory)
  const original=fingerprint()
  // 只在本次沙箱的副本上制造故障。保留原件，逐次还原并核对全部密封文件。
  const probe=async(name,part,bytes,reason,message)=>{
    const file=snapshot()+part,held=file+'.hold-'+marker
    renameSync(file,held)
    try{
      writeFileSync(file,bytes,{mode:0o600,flag:'wx'})
      await rejectedWake(name,503,reason,message)
    }finally{
      renameSync(held,file)
    }
    assert.deepEqual(fingerprint(),original)
  }
  await probe('imageMismatch','manifest',JSON.stringify({...manifest,image:sha(marker)}),'runtime',/镜像不一致/)
  await probe('missingKey','manifest',JSON.stringify({...manifest,keyID:'ck-'+sha(marker).slice(0,24)}),'checkpoint_key',/密钥/)
  const bytes=readFileSync(snapshot()+'memory.enc')
  bytes[16]^=1 // 16 字节盐之后的认证标签。工作盘解包成功也不能降级为只盘启动。
  await probe('damagedMemory','memory.enc',bytes,'runtime',/快照校验失败/)
  console.log('PASS 镜像声明不符、密钥引用不存在与密封块损坏均拒绝恢复，未退化为冷启')
}
try {
  volume=await user.ui('volumes',{name:'recover-'+marker.slice(0,8),sizeMB:32})
  assert.match(volume.id,/^vol-[a-f0-9]{20}$/)
  const result=await measure('create',()=>user.api('/sandboxes',{...small,timeout:1200,idleSeconds:600,autoPause:true,autoResume:true,
    volumeMounts:[{name:volume.id,path:'/mnt/data'}],
    metadata:{recovery_test:marker}},'POST',{'idempotency-key':marker}))
  sid=result.sandboxID
  assert.match(sid,/^rl-[a-f0-9]{20}$/)
  const first=pod()
  box=await Sandbox.connect(sid,user.opts)
  const current=await inspect()
  shape(current,small)
  assert.equal(first.generation,current.generation)
  const filename='/home/user/ack-proof'
  await box.files.write(filename,marker)
  await box.files.write('/mnt/data/proof',marker)
  assert.equal(await run('let step=41;step'),'41')
  await measure('takeover',restart)
  same(first,pod(),small)
  assert.equal(await run('++step'),'42')
  assert.equal(await box.files.read(filename),marker)
  console.log('PASS 测试 Worker 非正常退出后重新接管同一 Pod 与内存，旧客户端可继续使用')

  const resize=(from,to)=>user.api(api()+'/resources',{...to,expected:from},'PATCH')
  shape(await measure('increase',()=>resize(small,large)),large)
  same(first,pod(),large)
  await assert.rejects(resize(small,small),e=>e.status===409)
  await box.commands.run('dd if=/dev/zero of=/home/user/pad bs=1M count=18 2>&1')
  await assert.rejects(resize(large,{...large,diskSizeMB:16}),e=>e.status===409)
  assert.equal((await box.commands.run('stat -c %s /home/user/pad && rm /home/user/pad')).stdout.trim(),String(18*1048576))
  shape(await measure('decrease',()=>resize(large,small)),small)
  same(first,pod(),small)
  assert.equal(await run('++step'),'43')
  console.log('PASS 同一 Pod 原地升降 CPU、内存及可写工作盘，拒绝过期客户端和低于已用容量的缩容')
  await assert.rejects(other.api(api()+'/pause',{mode:'light'}),e=>e.status===404)
  await measure('lightSleep',()=>user.api(api()+'/pause',{mode:'light'}))
  const light=await inspect()
  assert.equal(light.sleepMode,'light')
  assert.equal(light.generation,current.generation)
  assert.equal((await user.quota()).active,before.active+1)
  same(first,pod(),small)
  await sleep(520)
  assert.ok((await inspect()).computeSeconds>light.computeSeconds)
  assert.equal(await measure('lightWake',()=>run('++step')),'44')
  assert.equal((await inspect()).generation,current.generation)
  same(first,pod(),small)
  console.log('PASS 浅休眠占用配额且继续计时，旧客户端同代唤醒，越权请求被拒绝')

  // 跨节点接续必须保留可读位置和父子关系。子进程继承已读 5 字节的句柄，
  // 唤醒后才放行。只比较文件内容无法区分真正的进程恢复与重新启动。
  const submitLate=await delayedUpload(current.generation)
  const tree=await box.commands.run(`set -eu
    exec 7<ack-proof
    read -r -N 5 prefix <&7
    echo "$BASHPID" > parent
    bash -ec 'echo "$PPID $BASHPID" > child; while [ ! -e continue ]; do sleep .3; done
      echo "$PPID $BASHPID" > recovered; cat <&7 > remaining'
    echo done > complete`,{background:true,timeoutMs:0})
  await tree.disconnect()
  await until(async()=>box.files.exists('/home/user/child'),'等待子进程打开文件')
  const read=name=>box.files.read('/home/user/'+name)
  const ids=(await read('child')).trim()
  assert.match(ids,/^\d+ \d+$/)
  assert.equal(ids.split(' ')[0],(await read('parent')).trim())
  await measure('pause',()=>box.pause({mode:'full',requestTimeoutMs:210000}))
  const cold=await inspect()
  assert.equal(cold.state,'paused')
  assert.ok(cold.snapshotBytes>0&&!cold.populated)
  report.snapshotBytes=cold.snapshotBytes
  pod(false)
  const q=await user.quota()
  for(const k of ['active','cpuCount','memoryMB'])assert.equal(q[k],before[k])
  assert.equal(q.diskSizeMB,before.diskSizeMB+small.diskSizeMB)
  await unavailableTarget()
  assert.equal(await measure('wake',()=>run('++step')),'45')
  const restored=pod()
  assert.ok(restored.uid!==first.uid&&restored.container!==first.container)
  report.nodeChanged=restored.node!==first.node
  report.instanceChanged=restored.provider!==first.provider
  report.zoneChanged=restored.zone!==first.zone
  if(report.crossNodeRequested){
    assert.ok(report.nodeChanged&&report.instanceChanged,'没有同时换节点与云实例')
    assert.ok(restored.required?.length&&restored.required.every(t=>t.matchExpressions?.some(e=>
      e.key==='kubernetes.io/hostname'&&e.operator==='NotIn'&&e.values.includes(first.hostname))),'恢复调度未排除源节点')
    report.sourceExcluded=true
  }
  const awake=await inspect()
  assert.equal(awake.generation,current.generation+1)
  assert.equal(restored.generation,awake.generation)
  assert.equal(awake.sandboxID,sid)
  assert.equal(await box.files.read(filename),marker)
  assert.equal(await box.files.read('/mnt/data/proof'),marker)
  await submitLate(awake.generation)
  await oneRunning()
  assert.equal(await run('++step'),'46')
  await box.files.write('/home/user/continue','1')
  await until(async()=>box.files.exists('/home/user/complete'),'原进程从原位置读取文件')
  assert.equal((await read('recovered')).trim(),ids)
  assert.equal(await read('remaining'),marker.slice(5))
  report.fileOffsetAndTree=true
  console.log('PASS 原父子进程和已打开的文件句柄跨深休眠保留，读取从第 6 字节继续')
  console.log('PASS 深休眠释放 Pod，计算归零，同会话和原客户端接续内存 41→46 与文件')
  // 在 gVisor 已停止写入、密文还没发布时终止控制器。磁盘中的临时目录不能被判为成功快照。
  const dir=sessionDir()
  const blob=await box.commands.run('dd if=/dev/urandom of=random.bin bs=1M count=6 2>&1 >/dev/null; sha256sum random.bin')
  const digest=blob.stdout.match(/[a-f0-9]{64}/)?.[0]
  assert.ok(digest)
  assert.equal(await run('const scratch=new Uint8Array(36*1024*1024).fill(73);scratch[0]+step'),'119')
  assert.ok(existsSync(dir+'/active'))
  const pause=user.api(api()+'/pause',{mode:'full'}).then(()=>0,e=>e.status||-1)
  await until(()=>existsSync(dir+'/captured')&&!existsSync(dir+'/active')&&!existsSync(dir+'/snapshot/manifest'),
    '等待 Pod 完成捕获、控制器尚未完成密封',45)
  await measure('republish',()=>restart('paused'))
  report.interruptedHttp=await pause
  assert.ok([409,502,503,504].includes(report.interruptedHttp),'中断的请求不能假报暂停成功')
  pod(false)
  assert.ok(existsSync(dir+'/snapshot/manifest')&&!existsSync(dir+'/pending')&&!existsSync(dir+'/captured'))
  const ops=await user.ui('events?q='+sid)
  assert.equal(ops.filter(e=>e.action==='recover_paused').length,1)
  await damagedCopies()
  assert.equal(await measure('republishWake',()=>run('scratch[0]+scratch[scratch.length-1]+(++step)')),'193')
  assert.equal((await box.commands.run('sha256sum random.bin')).stdout.split(' ')[0],digest)
  assert.equal(await box.files.read('/mnt/data/proof'),marker)
  assert.equal(await box.files.read('/home/user/late-commit'),marker)
  assert.equal((await inspect()).generation,current.generation+2)
  await oneRunning()
  report.recoveredAfterDamage=true
  console.log('PASS 捕获完成后故障中断，重启以原 Pod 重新密封，恢复 36 MiB 数组与 6 MiB 随机文件')
  console.log('ACK',JSON.stringify(report))
}finally{
  if(down)startWorker()
  if(sid)await user.remove(sid)
  if(sid)pod(false)
  if(volume)await user.ui('volumes/'+volume.id,undefined,'DELETE')
  const after=await user.quota()
  for(const k of allocated)assert.equal(after[k],before[k],k)
  await Promise.all([user.logout(),other.logout(),admin.logout()])
  save('ack-recovery',report)
}
