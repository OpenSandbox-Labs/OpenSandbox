// J18 只测单会话重复交付。按需启动和领取预热实例使用同一模板，准备时间与领取时间分开。
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync, readdirSync, statfsSync, statSync } from 'node:fs'
import { arch, availableParallelism, freemem, loadavg, release } from 'node:os'
import { join } from 'node:path'
import { stripVTControlCharacters } from 'node:util'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, save, testReplica, until } from './runtime.mjs'

const env=process.env, cluster=env.OPENSANDBOX_EXECUTOR==='kubernetes', node=env.OPENSANDBOX_NODE||'node-local'
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(node,/^[a-zA-Z0-9_-]+$/)
if(cluster)assert.match(env.OPENSANDBOX_K8S_NAMESPACE||'',/^[a-z0-9][a-z0-9-]{0,62}$/)
const side=await testReplica()
assert.notEqual(side,root)
const worker=join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'worker',node)
// 常规全量保持三轮。独立长测在每轮增加一次升降规格和从完整检查点创建的分支，单独保存结果。
const mixed=env.OPENSANDBOX_ACK_MIXED_ROUNDS!==undefined
const rounds=mixed?Number(env.OPENSANDBOX_ACK_MIXED_ROUNDS):3
if(mixed)assert.ok(cluster&&env.OPENSANDBOX_K8S_SPREAD_RESTORE==='1'&&Number.isInteger(rounds)&&rounds>0&&rounds<=24)
const user=await client(),mark=randomUUID()
const shape={cpuCount:1,memoryMB:384,diskSizeMB:64}
const maxMs=cluster?230000:45000
const opts={...user.opts,apiUrl:side,sandboxUrl:side,retries:0,timeoutMs:600000,requestTimeoutMs:maxMs}
const now=()=>performance.now(), start=now(), elapsed=t=>Math.round((now()-t)*10)/10
const report={timeUTC:new Date().toISOString(),rounds,unit:'ms',shape,environment:{
  executor:cluster?'kubernetes':'local',runtime:'gvisor',apiReplicas:2,client:process.version,
  arch:arch(),kernel:release(),controllerCpus:availableParallelism()
},samples:[],errors:[]}
const pick=(v,keys)=>Object.fromEntries(keys.map(k=>[k,v[k]]))
const usageKeys=['active','sessions','concurrency',...Object.keys(shape)]
const live=new Set()
let sid,template,rule,row,stage='setup'
const path=()=>'/sandboxes/'+sid
function load(){
  const fs=statfsSync(worker)
  return {controllerLoad1m:loadavg()[0],availableBytes:freemem(),diskFreeBytes:fs.bavail*fs.bsize}
}
async function measure(key,fn){
  stage=key
  const t=now()
  const value=await fn()
  row.ms[key]=elapsed(t)
  return value
}
async function usage(){
  const q=await user.ui('quota')
  const team=q.teams.find(t=>t.id==='demo')
  return {account:pick(q.usage,[...usageKeys,'volumeMB','volumes','templates','snapshots']),team:pick(team.usage,usageKeys)}
}
function expected(state){
  const quota=structuredClone(report.before.quota)
  quota.account.templates++
  for(const target of [quota.account,quota.team]){
    if(state==='released')continue
    target.sessions++
    target.diskSizeMB+=shape.diskSizeMB
    if(state==='paused')continue
    target.active++
    target.cpuCount+=shape.cpuCount
    target.memoryMB+=shape.memoryMB
  }
  return quota
}

// 同机其他套件可能同时运行，只核对本次 Worker 目录和自己创建的实例，不要求整台机器回到原水位。
const directories=()=>readdirSync(worker).filter(n=>/^rl-[a-f0-9]{20}$/.test(n))
function owned(){
  const bundles=directories()
  const mounts=readFileSync('/proc/self/mountinfo','utf8').split('\n').filter(line=>
    line.split(' ')[4]?.startsWith(worker+'/')).length
  const count=name=>bundles.filter(id=>existsSync(join(worker,id,name))).length
  return {bundles:bundles.length,mounts,checkpoints:count('snapshot/manifest'),
    pending:count('pending')+count('captured'),volumeLeases:count('ack-volumes')}
}
async function baseline(){
  return {quota:await usage(),owned:owned(),load:load()}
}
function localPids(){
  const file='/sys/fs/cgroup/'+sid+'/pids.current'
  return existsSync(file)?Number(readFileSync(file,'utf8')):0
}
// ACK 仅按当前沙箱标签读 Pod。UID 和节点名称只在内存中比较，报告仅留替换、迁移结论。
function runtime(active,id=sid){
  if(!cluster){
    const pids=localPids()
    assert.equal(pids>0,active)
    return {proof:{controllerCgroupPids:pids}}
  }
  const raw=execFileSync(env.OPENSANDBOX_KUBECTL||'kubectl',['--request-timeout=12s','-n',env.OPENSANDBOX_K8S_NAMESPACE,
    'get','pods','-l','app.kubernetes.io/name=opensandbox-sandbox,opensandbox.io/session='+id,'-o','json'],
    {encoding:'utf8',timeout:16000,stdio:['ignore','pipe','pipe']})
  const {items}=JSON.parse(raw)
  assert.equal(items.length,Number(active))
  if(!active)return {proof:{pods:0}}
  const p=items[0],c=p.status.containerStatuses.find(s=>s.name==='runtime')
  assert.ok(p.metadata.labels['opensandbox.io/session']===id&&p.metadata.uid&&p.spec.nodeName)
  assert.ok(p.status.phase==='Running'&&c.ready&&c.restartCount===0&&c.containerID)
  return {pod:p.metadata.uid,container:c.containerID,node:p.spec.nodeName,proof:{
    pods:1,restarts:c.restartCount,podGeneration:Number(p.metadata.labels['opensandbox.io/generation'])}}
}
async function state(label,generation,mode,previous){
  stage=label
  const active=mode!=='paused'
  const physical=runtime(active)
  const s=await user.ui('sandboxes/'+sid)
  const sample=row.states[label]={...physical.proof,generation:s.generation,snapshotBytes:s.snapshotBytes,
    computeSeconds:s.computeSeconds,quota:await usage(),owned:owned(),load:load()}
  assert.equal(s.generation,generation)
  assert.equal(s.state,active?'running':'paused')
  assert.equal(s.sleepMode==='light',mode==='light')
  assert.equal(s.populated,active)
  assert.deepEqual(sample.quota,expected(mode))
  assert.equal(sample.owned.bundles,1)
  assert.equal(sample.owned.pending,0)
  assert.equal(sample.owned.volumeLeases,0)
  assert.equal(sample.owned.checkpoints,Number(!active))
  if(active){
    if(cluster)assert.equal(sample.podGeneration,generation)
    assert.equal(s.snapshotBytes,0)
    assert.deepEqual(pick(s.actual,Object.keys(shape)),shape)
    sample.guest=pick(s.actual,['pids','memoryBytes','diskBytes','cpuUsec','cores','oom'])
    assert.ok(s.actual.memoryBytes>0&&s.actual.pids>0&&s.actual.oom===0)
    if(cluster&&previous){
      sample.replaced=physical.pod!==previous.pod
      sample.moved=physical.node!==previous.node
      assert.equal(sample.replaced,mode!=='light')
      assert.equal(physical.container!==previous.container,sample.replaced)
      if(!sample.replaced)assert.equal(sample.moved,false)
    }
  }else{
    assert.equal(s.pauseMode,'full')
    assert.equal(sample.owned.mounts,report.before.owned.mounts)
    assert.ok(!s.actual&&s.snapshotBytes>0)
    const sealed=['work.enc','memory.enc'].map(n=>statSync(join(worker,sid,'snapshot',n)))
    assert.equal(sealed.reduce((v,f)=>v+f.blocks*512,0),s.snapshotBytes)
  }
  return physical
}

// 代码流第一帧只有执行号。观察到正确 stdout 的时点才计作首显，不能拿 HTTP 响应头代替。
async function code(box,key,turn,origin=now()){
  stage=key
  const t=now()
  const script=(turn===1?'let seq=0; ':'')+"console.log('count-'+(++seq)); seq"
  const res=await fetch(side+'/execute',{method:'POST',redirect:'error',signal:AbortSignal.timeout(maxMs),
    headers:{'content-type':'application/json','e2b-sandbox-id':sid,'x-access-token':box.envdAccessToken,
      'e2b-traffic-access-token':box.trafficAccessToken},
    body:JSON.stringify({language:'javascript',code:script})})
  if(!res.ok)throw Object.assign(new Error('代码调用失败'),{status:res.status})
  const events=[],decoder=new TextDecoder()
  let rest=''
  for await(const bytes of res.body){
    const lines=(rest+decoder.decode(bytes,{stream:true})).split('\n')
    rest=lines.pop()
    for(const line of lines){
      const frame=JSON.parse(line)
      if(!events.length)row.ms[key+'FirstFrame']=elapsed(t)
      if(frame.type==='stdout'){
        assert.equal(frame.text,'count-'+turn+'\n')
        row.ms[key+'FirstStdout']=elapsed(t)
        row.ms[key+'ToOutput']=elapsed(origin)
      }
      events.push(frame)
    }
  }
  row.ms[key+'Done']=elapsed(origin)
  assert.equal(rest+decoder.decode(),'')
  assert.deepEqual(events.map(e=>e.type),['number_of_executions','stdout','result','done'])
  assert.equal(events[0].execution_count,turn)
  assert.equal(events[0].execution_id,events[3].execution_id)
  assert.equal(events[2].text,String(turn))
  assert.equal(events[3].status,'ok')
}

async function terminal(sdk){
  stage='pty'
  const t=now()
  let data='',send
  const onData=chunk=>{
    data+=Buffer.from(chunk).toString()
    if(stripVTControlCharacters(data).trim())row.ms.ptyFirstVisible??=elapsed(t)
    if(send&&data.includes('tty:29 109:42'))row.ms.ptyInputToOutput??=elapsed(send)
  }
  const term=await sdk.pty.create({rows:29,cols:109,onData,timeoutMs:30000,requestTimeoutMs:maxMs})
  row.ms.ptyOpen=elapsed(t)
  try{
    // 先等真正的提示符出现，再发送命令。期望的算术结果和窗口尺寸都不在命令原文里。
    await until(()=>row.ms.ptyFirstVisible!==undefined,'终端首显',15)
    const cmd="test -t 0 && test -t 1 && printf %s "+mark+" > cycle && printf 'tty:%s:%s\\n' \"$(stty size)\" \"$((6*7))\"; exit $?\n"
    send=now()
    await sdk.pty.sendInput(term.pid,new TextEncoder().encode(cmd))
    assert.equal((await term.wait()).exitCode,0)
    assert.ok(Number.isFinite(row.ms.ptyInputToOutput))
    row.ms.ptyDone=elapsed(t)
  }finally{
    await term.disconnect()
  }
  assert.equal(await sdk.files.read('/home/user/cycle'),mark)
  assert.equal((await user.api(path()+'/activity')).busy,false)
}

// 检查客户可见规格、执行容器和账目。升级后立刻缩回，不能替换 Pod 来伪装原地调整。
async function adjust(generation,initial){
  const large={cpuCount:1.5,memoryMB:768,diskSizeMB:128}
  for(const [key,prior,next] of [['up',shape,large],['down',large,shape]]){
    const response=await measure(key,()=>user.api(path()+'/resources',{...next,expected:prior},'PATCH'))
    assert.equal(response.generation,generation)
    assert.deepEqual(pick(response.actual,Object.keys(shape)),next)
    const checked=runtime(true)
    assert.equal(checked.pod,initial.pod)
    assert.equal(checked.container,initial.container)
    const q=await usage()
    for(const scope of ['account','team'])for(const k of Object.keys(next)){
      assert.equal(q[scope][k]-report.before.quota[scope][k],next[k])
    }
    row.states[key]={...checked.proof,generation,actual:pick(response.actual,Object.keys(shape)),sameContainer:true}
  }
}

// 在父本仍深停时派生一次真正的内存分叉。分支写入自己的内存和磁盘，原 SDK 随后独立验证父本。
async function branch(){
  const prior=await baseline()
  const items=await measure('fork',()=>user.api(path()+'/fork',{count:1,mode:'full',timeout:300},'POST',{'idempotency-key':randomUUID()}))
  const child=items[0].sandbox
  assert.ok(child&&child.sandboxID!==sid)
  const id=child.sandboxID
  live.add(id)
  assert.match(child.sourceSnapshot,/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/)
  assert.ok(!existsSync(join(worker,'snapshots',child.sourceSnapshot)))
  runtime(false)
  const childPod=runtime(true,id)
  const other=await Sandbox.connect(id,opts)
  const next=await other.runCode('seq+=100;seq',{language:'javascript',requestTimeoutMs:maxMs})
  assert.equal(next.error,undefined)
  assert.equal(next.text,'103')
  assert.equal(await other.files.read('/home/user/cycle'),mark)
  await other.files.write('/home/user/cycle','branch')
  assert.equal(await other.files.read('/home/user/cycle'),'branch')
  const during=await usage()
  for(const scope of ['account','team']){
    assert.equal(during[scope].sessions,prior.quota[scope].sessions+1)
    assert.equal(during[scope].active,prior.quota[scope].active+1)
  }
  assert.equal(during.account.snapshots,prior.quota.account.snapshots)
  await measure('forkRelease',()=>user.remove(id))
  runtime(false,id)
  const after=await baseline()
  assert.deepEqual(after.quota,prior.quota)
  assert.deepEqual(after.owned,prior.owned)
  const detail=await user.ui('billing?range=3600&sid='+id)
  assert.ok(detail.details.length&&detail.details.every(v=>v.sid===id&&v.kind==='running'&&v.until!==null))
  assert.equal(new Set(detail.details.map(v=>v.since)).size,1)
  live.delete(id)
  row.branch={...childPod.proof,temporaryRemoved:true,isolatedFile:true,counter:Number(next.text),after:after.owned,closed:1}
}

async function transitions(box,sdk,initial){
  let generation=box.generation
  const pause=(key,args)=>measure(key,()=>user.api(path()+'/pause',args))
  if(mixed)await adjust(generation,initial)
  await pause('lightPause',{mode:'light'})
  await state('light',generation,'light',initial)
  await code(box,'lightWake',2)
  const awake=await user.api(path())
  assert.ok(awake.state==='running'&&!awake.sleepMode&&awake.generation===generation)
  let previous=initial
  for(const [i,kind] of ['auto','manual'].entries()){
    const freeze=now()
    await pause(kind+'Pause',{})
    await state(kind+'Paused',generation,'paused')
    row.ms[kind+'PauseVerified']=elapsed(freeze)
    if(mixed&&kind==='manual')await branch()
    // 自动唤醒直接复用深停前的执行令牌，手动路径从显式恢复开始计到相同代码首条正确输出。
    const wake=now()
    if(kind==='manual')await measure('manualResume',()=>user.api(path()+'/resume',{}))
    await code(box,kind,3+i,wake)
    previous=await state(kind+'Restored',++generation,'running',previous)
    if(mixed)assert.equal(row.states[kind+'Restored'].moved,true)
    assert.equal(await sdk.files.read('/home/user/cycle'),mark)
  }
  const events=await user.ui('events?q='+sid)
  row.events={}
  for(const [name,count] of Object.entries({light_sleep:1,light_wake:1,pause:2,wake:1,resume:1})){
    row.events[name]=events.filter(e=>e.sid===sid&&e.action===name).length
    assert.equal(row.events[name],count)
  }
}

// 计量按日分片。逐段核对互不重叠，再按原始区间计数，跨午夜不应被误判为多扣一次。
async function billing(){
  stage='billing'
  const bill=await user.ui('billing?range=3600&sid='+sid)
  // 分叉生成的临时快照按独立存储资源结算，可以与父本暂停区间重叠。分别检查时间与总量。
  const spans=bill.details.filter(v=>v.kind!=='snapshot').toSorted((a,b)=>a.from-b.from)
  const archives=bill.details.filter(v=>v.kind==='snapshot').toSorted((a,b)=>a.from-b.from)
  if(row.branch){
    const held=archives.reduce((n,v,i)=>{
      assert.ok(v.sid===sid&&v.until!==null&&v.to>v.from&&v.bytes>0&&v.cpuCount===0)
      assert.ok(!i||archives[i-1].to<=v.from)
      return n+(v.to-v.from)*v.bytes/2**30
    },0)
    assert.ok(held>0&&Math.abs(held-bill.usage.snapshotGiBSeconds)<1e-6)
    assert.equal(new Set(archives.map(v=>v.since)).size,1)
    row.branch.snapshotGiBSeconds=held
  }else assert.equal(archives.length,0)
  let cpuSeconds=0
  const unique=new Map()
  for(const [i,v] of spans.entries()){
    assert.ok(v.sid===sid&&v.until!==null&&v.to>v.from)
    assert.ok(!i||spans[i-1].to<=v.from)
    cpuSeconds+=(v.to-v.from)*v.cpuCount
    unique.set(v.since,v)
  }
  const entries=[...unique.values()]
  const expectedKinds=row.layer==='image'?['running','paused','running','paused','running']:['warm','running']
  if(row.branch)expectedKinds.splice(1,0,'running','running')
  assert.deepEqual(entries.map(v=>v.kind),expectedKinds)
  if(row.branch)assert.deepEqual(entries.filter(v=>v.kind==='running').map(v=>v.cpuCount),[1,1.5,1,1,1])
  if(row.layer==='image'){
    assert.deepEqual(entries.filter(v=>v.kind==='paused').map(v=>v.bytes),
      [row.states.autoPaused.snapshotBytes,row.states.manualPaused.snapshotBytes])
  }
  assert.ok(Math.abs(cpuSeconds-bill.usage.cpuSeconds)<1e-6)
  row.billing={closed:entries.length,cpuSeconds,pausedGiBSeconds:bill.usage.pausedGiBSeconds}
}

async function sample(round,layer){
  row={round,layer,atMs:elapsed(start),ms:{},states:{},passed:false}
  report.samples.push(row)
  let warm,prepared
  if(layer==='warm'){
    warm=await measure('warmPrepare',()=>user.ui(rule,{minIdle:0,maxIdle:1,ttlSeconds:300}))
    assert.equal(warm.idle,1)
    // 空位尚未签发令牌。只在独享目录有唯一实例时关联，领取后同时核对会话、Pod 和容器没有更换。
    const slots=directories()
    assert.equal(slots.length,1)
    sid=slots[0]
    prepared=runtime(true)
    row.states.prepared={...prepared.proof,...await baseline()}
    assert.deepEqual(row.states.prepared.quota,expected('running'))
  }
  const origin=now()
  const box=await measure(layer+'Create',()=>user.api('/sandboxes',{templateID:template.id,
    timeout:600,idleSeconds:300,autoResume:true,metadata:{cycle:mark}}))
  const sameSlot=box.sandboxID===sid
  sid=box.sandboxID
  assert.match(sid,/^rl-[a-f0-9]{20}$/)
  live.add(sid)
  assert.equal(box.build,template.build)
  assert.equal(box.startup.layer,layer)
  assert.deepEqual(pick(box,Object.keys(shape)),shape)
  row.ms[layer+'Worker']=box.startup.workerMs
  await code(box,layer,1,origin)
  if(warm){
    assert.ok(sameSlot)
    const used=await user.ui(rule)
    assert.equal(used.idle,0)
    assert.equal(used.hits,warm.hits+1)
    await user.ui(rule,undefined,'DELETE')
  }
  const initial=await state('running',box.generation,'running')
  if(warm){
    if(cluster)assert.ok(initial.pod===prepared.pod&&initial.container===prepared.container)
    row.reusedSlot=true
  }
  if(layer==='image'){
    const sdk=await measure('sdkConnect',()=>Sandbox.connect(sid,opts))
    await terminal(sdk)
    await transitions(box,sdk,initial)
  }
  const t=now()
  await measure(layer+'Release',()=>user.remove(sid))
  stage='release'
  await assert.rejects(user.api(path()),e=>e.status===404)
  const {proof}=runtime(false)
  assert.ok(!existsSync(join(worker,sid)))
  const after=await baseline()
  assert.deepEqual(after.owned,report.before.owned)
  assert.deepEqual(after.quota,expected('released'))
  row.states.released={...proof,...after}
  row.ms[layer+'ReleaseVerified']=elapsed(t)
  live.delete(sid)
  await billing()
  row.passed=true
  console.log('PASS J18',round,layer,'代码首显',row.ms[layer+'ToOutput'],'ms','回收核验',row.ms[layer+'ReleaseVerified'],'ms')
}
function summarize(){
  const passed=report.samples.filter(s=>s.passed)
  const keys=new Set(passed.flatMap(s=>Object.keys(s.ms)))
  const summary={}
  for(const key of keys){
    const values=passed.map(s=>s.ms[key]).filter(Number.isFinite).sort((a,b)=>a-b)
    const n=values.length
    summary[key]={n,p50:values[Math.ceil(n*.5)-1],p95:values[Math.ceil(n*.95)-1],max:values.at(-1)}
  }
  const restored=passed.flatMap(s=>Object.values(s.states).filter(v=>v.replaced))
  report.summary={success:passed.length,prewarmHits:passed.filter(s=>s.reusedSlot).length,
    failures:report.errors.filter(e=>e.status!==429).length,
    rejected429:report.errors.filter(e=>e.status===429).length,
    replacedPods:restored.length,crossNode:restored.filter(v=>v.moved).length,ms:summary}
  report.elapsedMs=elapsed(start)
  report.passed=!report.errors.length&&passed.length===rounds*2
  if(mixed){
    report.summary.branches=passed.filter(s=>s.branch?.closed).length
    report.summary.intervals=passed.reduce((n,s)=>n+s.billing.closed+(s.branch?.closed+1||0),0)
    report.passed&&=report.summary.branches===rounds&&report.summary.crossNode===2*rounds
  }
  save(mixed?'ack-mixed':'ack-cycles',report)
}
function failure(phase,error){
  const status=error.statusCode??error.status
  const item={phase,round:row?.round,layer:row?.layer,type:error.name,status:Number.isInteger(status)?status:undefined,
    line:error.stack?.match(/ack-cycles\.mjs:(\d+)/)?.[1]}
  report.errors.push(item)
  console.error('FAIL J18',JSON.stringify(item))
}
async function cleanup(phase,fn){
  try{await fn()}catch(error){failure(phase,error)}
}
try{
  report.before=await baseline()
  assert.equal(report.before.owned.bundles,0)
  assert.equal(report.before.quota.account.sessions,0)
  template=await user.ui('templates',{name:'cycles-'+mark.slice(0,8),base:'base',...shape})
  assert.equal(template.status,'ready')
  rule='templates/'+template.id+'/prewarm'
  for(let round=1;round<=rounds;round++){
    await sample(round,'image')
    await sample(round,'warm')
  }
}catch(error){
  failure(stage,error)
}finally{
  if(template){
    // 创建响应丢失时只找回本次唯一标记对应的实例。不能清理其他套件或其他模板的会话。
    if(report.errors.length){
      await cleanup('warmCleanup',()=>user.ui(rule,undefined,'DELETE'))
      await cleanup('discover',async()=>{
        for(const s of await user.ui('sandboxes'))if(s.templateID===template.id&&s.metadata?.cycle===mark)live.add(s.sandboxID)
      })
    }
    for(const id of live)await cleanup('remove',()=>user.remove(id))
    await cleanup('template',()=>user.ui('templates/'+template.id,undefined,'DELETE'))
    await cleanup('final',async()=>{
      report.after=await baseline()
      assert.deepEqual(report.after.owned,report.before.owned)
      assert.deepEqual(report.after.quota,report.before.quota)
    })
  }
  await cleanup('logout',()=>user.logout())
  summarize()
}
if(!report.passed)process.exitCode=1
else console.log('PASS J18',rounds,'轮镜像与热实例交付、终端、浅停、自动和手动接续、回收及账目核对')
