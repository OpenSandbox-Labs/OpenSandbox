// J06 只操作本次独立工作区的会话。通过租户 API 发起变配，分别从 Pod、运行时和计量账本核实。
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, save, sleep, testReplica, timed, until } from './runtime.mjs'

const env=process.env, ns=env.OPENSANDBOX_K8S_NAMESPACE
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(ns||'',/^[a-z0-9][a-z0-9-]{0,45}$/)
const replica=await testReplica()
assert.notEqual(replica,root)
const user=await client(), other=await client('other')
const before=await user.quota(), MiB=1024**2
const small={cpuCount:1,memoryMB:384,diskSizeMB:64}
const large={cpuCount:1.5,memoryMB:768,diskSizeMB:128}
const shape=({cpuCount,memoryMB,diskSizeMB})=>({cpuCount,memoryMB,diskSizeMB})
const report={timeUTC:new Date().toISOString(),passed:false,small,large,rounds:[]}
let sid,box,first,generation,writerPID,markID=0
const endpoint=()=>'/sandboxes/'+sid
const inspect=()=>user.ui('sandboxes/'+sid)
const read=file=>box.files.read('/home/user/'+file)
const write=(file,value='1')=>box.files.write('/home/user/'+file,value)
const waitFile=file=>until(()=>box.files.exists('/home/user/'+file),file,45)
const logs=pid=>user.api(endpoint()+'/commands/'+pid+'/logs')
const digest=data=>createHash('sha256').update(data).digest('hex')
const guestHeaders=()=>({'e2b-sandbox-id':sid,'x-access-token':box.envdAccessToken,
  'e2b-traffic-access-token':box.trafficAccessToken})

// 等待节点变配较久时日志可能超过文件接口单次 1 MiB 上限，只在写者退出后按同一版本读完整文件。
async function sequence(size){
  if(size<=MiB)return read('sequence')
  let raw='',etag
  for(let start=0;start<size;start+=MiB){
    const end=Math.min(start+MiB,size)-1
    const r=await fetch(root+'/files?path=/home/user/sequence',{redirect:'error',signal:AbortSignal.timeout(240000),
      headers:{...guestHeaders(),range:'bytes='+start+'-'+end,...(etag?{'if-match':etag}:{})}})
    assert.equal(r.status,206)
    assert.equal(r.headers.get('content-range'),'bytes '+start+'-'+end+'/'+size)
    etag??=r.headers.get('etag')
    assert.ok(etag&&etag===r.headers.get('etag'))
    raw+=await r.text()
  }
  return raw
}

function pod(expected){
  assert.match(sid,/^rl-[a-f0-9]{20}$/)
  const result=spawnSync(env.OPENSANDBOX_KUBECTL||'kubectl',['--request-timeout=20s','-n',ns,'get',
    'pod','opensandbox-'+sid,'--ignore-not-found','-o','json'],{encoding:'utf8',timeout:26000})
  assert.ifError(result.error)
  assert.equal(result.status,0,'读取执行 Pod 失败')
  if(!expected){
    assert.equal(result.stdout.trim(),'','会话已暂停或删除，原 Pod 仍在')
    return
  }
  const {metadata,spec,status}=JSON.parse(result.stdout)
  assert.equal(metadata.namespace,ns)
  assert.equal(metadata.labels['opensandbox.io/session'],sid)
  assert.equal(metadata.name,'opensandbox-'+sid)
  assert.ok(Number.isInteger(metadata.generation)&&metadata.generation>0)
  assert.equal(status.phase,'Running')
  assert.equal(status.qosClass,'Guaranteed')
  const runtime=spec.containers.find(c=>c.name==='runtime')
  const c=status.containerStatuses.find(c=>c.name==='runtime')
  assert.ok(c.ready&&c.containerID&&c.state.running.startedAt&&metadata.uid&&spec.nodeName)
  assert.equal(c.restartCount,0)
  const compute=({cpu,memory})=>({cpuCount:cpu.endsWith('m')?Number(cpu.slice(0,-1))/1000:Number(cpu),
    memoryMB:memory.endsWith('Mi')?Number(memory.slice(0,-2)):Number(memory)/MiB})
  const requests=compute(runtime.resources.requests), limits=compute(runtime.resources.limits)
  const effective=compute(c.resources.limits)
  const allocated=c.allocatedResources?compute(c.allocatedResources):null
  for(const observed of [requests,limits,effective,compute(c.resources.requests),...(allocated?[allocated]:[])]){
    assert.deepEqual(observed,{cpuCount:expected.cpuCount,memoryMB:expected.memoryMB})
  }
  return {identity:{node:spec.nodeName,pod:metadata.uid,container:c.containerID,started:c.state.running.startedAt},
    requests,limits,effective,allocated,podGeneration:metadata.generation}
}

async function quota(expected,phase){
  const q=await user.quota()
  const active=Number(phase==='running'), present=Number(phase!=='deleted')
  const used={sessions:present,active,cpuCount:active*expected.cpuCount,memoryMB:active*expected.memoryMB,
    diskSizeMB:present*expected.diskSizeMB}
  for(const k of Object.keys(used))assert.equal(q[k]-before[k],used[k],phase+' 配额 '+k)
  return used
}
async function verify(expected,phase='running',online=true){
  const row=await inspect()
  assert.equal(row.state,phase)
  assert.deepEqual(shape(row),expected)
  assert.deepEqual(row.desired,expected)
  assert.equal(row.target,null)
  const reservation=await quota(expected,phase)
  if(phase==='paused'){
    assert.ok(!row.actual&&row.captured.memoryBytes>0&&row.snapshotBytes>0)
    assert.equal(row.generation,generation)
    pod(null)
    return {row,reservation}
  }
  const {actual,minimum}=row
  assert.deepEqual(shape(actual),expected)
  assert.equal(actual.oom,0)
  assert.ok(actual.memoryBytes>0&&actual.diskBytes>=0&&actual.diskBytes<=expected.diskSizeMB*MiB)
  assert.deepEqual(minimum,{cpuCount:.25,memoryMB:Math.max(128,Math.ceil(actual.memoryBytes/MiB)+32),
    diskSizeMB:Math.max(16,Math.ceil(actual.diskBytes/MiB)+1)})
  const runtime=pod(expected)
  if(first&&online){
    assert.equal(row.generation,generation)
    assert.deepEqual(runtime.identity,first.identity)
    assert.equal((await logs(writerPID)).running,true)
  }
  return {row,reservation,runtime}
}

// 操作窗口可能跨北京时间零点。合并同一原始计量段的日期切片，独立复算每段费用与总量。
const spans=[]
const near=(a,b)=>assert.ok(Math.abs(a-b)<1e-9*Math.max(1,Math.abs(b)),a+' ≠ '+b)
async function billing(closed=false){
  const bill=await user.ui('billing?sid='+sid)
  const p=bill.prices
  assert.equal(p.currency,'CNY')
  assert.ok(p.cpu>0&&p.memory>0&&p.disk>0&&p.paused>0)
  const sum={seconds:0,cpuSeconds:0,memoryGiBSeconds:0,diskGiBSeconds:0,pausedGiBSeconds:0,estimatedCny:0}
  const groups=[]
  for(const r of bill.details){
    assert.equal(r.sid,sid)
    assert.ok(r.seconds>0&&r.from>=r.since)
    near(r.seconds,r.to-r.from)
    const prev=groups.at(-1)
    if(prev&&r.since===prev.since){
      assert.equal(prev.to,r.from)
      assert.equal(prev.until,r.until)
      assert.notEqual(prev.day,r.day)
    }else{
      if(prev)assert.ok(prev.until!==null&&prev.until<=r.since,'计量时间重叠')
      groups.push({since:r.since,until:r.until,kind:r.kind,seconds:0,estimatedCny:0})
    }
    const g=groups.at(-1), expected=spans[groups.length-1]
    assert.ok(expected,'存在额外计量段')
    assert.equal(r.kind,expected.kind)
    if(expected.requestID)assert.equal(r.rid,expected.requestID)
    let hourly
    if(r.kind==='running'){
      assert.deepEqual(shape(r),expected.shape)
      hourly=r.cpuCount*p.cpu+(r.memoryMB*p.memory+r.diskSizeMB*p.disk)/1024
      sum.seconds+=r.seconds
      sum.cpuSeconds+=r.cpuCount*r.seconds
      sum.memoryGiBSeconds+=r.memoryMB*r.seconds/1024
      sum.diskGiBSeconds+=r.diskSizeMB*r.seconds/1024
    }else{
      assert.equal(r.kind,'paused')
      assert.equal(r.bytes,expected.bytes)
      hourly=r.bytes*p.paused/1024**3
      sum.pausedGiBSeconds+=r.bytes*r.seconds/1024**3
    }
    const charge=hourly*r.seconds/3600
    near(r.estimatedCny,charge)
    sum.estimatedCny+=charge
    Object.assign(g,{day:r.day,to:r.to,hourly,shape:expected.shape,bytes:expected.bytes,requestID:r.rid})
    g.seconds+=r.seconds
    g.estimatedCny+=charge
  }
  assert.equal(groups.length,spans.length)
  for(const [i,g] of groups.entries()){
    assert.equal(g.until===null,!closed&&i===groups.length-1)
    near(g.seconds,(g.until??bill.to)-g.since)
  }
  for(const k of Object.keys(sum))near(bill.usage[k],sum[k])
  report.billing={prices:p,segments:groups,usage:sum}
  return {segment:groups.length,hourly:groups.at(-1).hourly,estimatedCny:sum.estimatedCny}
}

// 用同一打开的描述符持续写入。预占日志页，工作盘边界测试短暂收到 ENOSPC 时仍可保留序列证据。
function writer(){
  const fs=require('node:fs')
  const hash=require('node:crypto').createHash('sha256')
  const child=require('node:child_process').spawn('/bin/sleep',['1800'],{stdio:'ignore'})
  const fd=fs.openSync('sequence','wx+')
  const reserved=3*1024*1024
  if(fs.writeSync(fd,Buffer.alloc(reserved,46),0,reserved,0)!==reserved)throw Error('日志预分配失败')
  let n=0,offset=0,next=1
  const timer=setInterval(()=>{
    if(child.exitCode!==null||child.signalCode)throw Error('写者的子进程退出')
    const line=[++n,process.pid,child.pid,offset,Date.now(),process.hrtime.bigint()/1000n].join(',')+'\n'
    if(offset+line.length>reserved||fs.writeSync(fd,line)!==line.length)throw Error('日志写入不完整')
    hash.update(line)
    offset+=line.length
    if(fs.existsSync('mark-'+next)){
      fs.writeFileSync('ack.tmp',String(n))
      fs.renameSync('ack.tmp','ack-'+next++)
    }
    if(fs.existsSync('finish')){
      clearInterval(timer)
      fs.ftruncateSync(fd,offset)
      fs.closeSync(fd)
      child.kill()
      fs.writeFileSync('finished',JSON.stringify({n,offset,sha256:hash.digest('hex')}))
    }
  },30)
}
async function marker(){
  const id=++markID
  await write('mark-'+id)
  await waitFile('ack-'+id)
  return Number(await read('ack-'+id))
}
async function startJob(name,fn){
  await write(name,'('+fn.toString()+')()')
  const job=await box.commands.run('exec node '+name,{background:true,timeoutMs:0})
  await job.disconnect()
  return job.pid
}
async function exited(pid){
  const row=await until(async()=>{const r=await logs(pid);return r.running?null:r},'等待后台命令退出',45)
  assert.equal(row.exitCode,0)
}
async function checkWriter(){
  await write('finish')
  await waitFile('finished')
  await exited(writerPID)
  const done=JSON.parse(await read('finished')), raw=await sequence(done.offset)
  assert.equal(digest(raw),done.sha256)
  const lines=raw.trimEnd().split('\n'), rows=lines.map(s=>s.split(',').map(Number))
  assert.equal(rows.length,done.n)
  assert.equal(raw.length,done.offset)
  let offset=0
  for(const [i,row] of rows.entries()){
    assert.equal(row.length,6)
    assert.deepEqual(row.slice(0,4),[i+1,rows[0][1],rows[0][2],offset])
    assert.ok(row[1]>0&&row[2]>0&&row[1]!==row[2])
    if(i)assert.ok(row[4]>=rows[i-1][4]&&row[5]>rows[i-1][5])
    offset+=lines[i].length+1
  }
  assert.equal(offset,done.offset)
  function gaps(start,end){
    let wall=0,mono=0
    assert.ok(start>0&&end>start&&end<=rows.length)
    for(let i=start;i<end;i++){
      wall=Math.max(wall,rows[i][4]-rows[i-1][4])
      mono=Math.max(mono,(rows[i][5]-rows[i-1][5])/1000)
    }
    return {maxObservedGapMs:wall,maxMonotonicGapMs:mono}
  }
  for(const round of report.rounds)Object.assign(round,gaps(round.start,round.end))
  Object.assign(report,{records:rows.length,bytes:offset,sha256:done.sha256,
    writer:{pid:rows[0][1],child:rows[0][2]},...gaps(1,rows.length)})
}


// 两种负载都在待测客体内建立，持有至缩容被拒绝并读回校验，随后释放再正常缩容。
function holder(){
  const fs=require('node:fs'), crypto=require('node:crypto'), buf=Buffer.alloc(400*1024*1024,7)
  function sample(name){
    fs.writeFileSync(name+'.tmp',crypto.createHash('sha256').update(buf).digest('hex'))
    fs.renameSync(name+'.tmp',name)
  }
  sample('held')
  const timer=setInterval(()=>{
    if(fs.existsSync('release')){
      clearInterval(timer)
      sample('released')
    }
  },50)
}
function fillDisk(){
  const fs=require('node:fs'), block=Buffer.alloc(1024*1024,69), fd=fs.openSync('bounded','wx+')
  let bytes=0,code
  try{
    while(bytes<129*block.length){
      const n=fs.writeSync(fd,block)
      if(!n)throw Error('工作盘写入无进展')
      bytes+=n
    }
  }catch(err){
    if(err.code!=='ENOSPC')throw err
    code=err.code
  }
  if(code!=='ENOSPC'||bytes<72*block.length)throw Error('工作盘未在预期容量内触发 ENOSPC')
  fs.ftruncateSync(fd,72*block.length)
  fs.closeSync(fd)
  process.stdout.write(JSON.stringify({bytes,code}))
}
function expectedHash(mib,value){
  const hash=createHash('sha256'), block=Buffer.alloc(MiB,value)
  for(let i=0;i<mib;i++)hash.update(block)
  return hash.digest('hex')
}
async function pressureMemory(){
  const baseline=(await inspect()).actual.memoryBytes
  assert.ok(baseline+(400+64)*MiB<large.memoryMB*MiB,'内存余量不足以安全建立工作集')
  const pid=await startJob('hold.cjs',holder)
  await waitFile('held')
  const sha256=expectedHash(400,7)
  assert.equal(await read('held'),sha256)
  const peak=await inspect()
  assert.ok(peak.actual.memoryBytes>small.memoryMB*MiB&&peak.minimum.memoryMB>small.memoryMB)
  // 让本次 400 MiB 工作集覆盖节点采样周期，释放后立刻缩容，检验短暂的旧采样不会触发重复写入。
  await sleep(12000)
  await adjust('危险内存缩容',{memoryMB:small.memoryMB},'memory')
  assert.ok((await logs(pid)).running)
  await write('release')
  await waitFile('released')
  await exited(pid)
  assert.equal(await read('released'),sha256)
  report.memory={baseline,heldBytes:400*MiB,observed:peak.actual.memoryBytes,minimum:peak.minimum.memoryMB,sha256}
}
async function pressureDisk(){
  await write('fill.cjs','('+fillDisk.toString()+')()')
  const baseline=(await inspect()).actual.diskBytes
  const {bytes,code}=JSON.parse((await box.commands.run('node fill.cjs',{timeoutMs:60000})).stdout)
  assert.equal(code,'ENOSPC')
  assert.ok(bytes>small.diskSizeMB*MiB&&bytes<=large.diskSizeMB*MiB)
  assert.ok(Math.abs(large.diskSizeMB*MiB-baseline-bytes)<MiB,'实际可写上限与工作盘容量不一致')
  const peak=await inspect()
  assert.ok(peak.actual.diskBytes>=72*MiB&&peak.minimum.diskSizeMB>small.diskSizeMB)
  const sha256=expectedHash(72,69)
  const check=async()=>assert.equal((await box.commands.run('sha256sum bounded',{timeoutMs:60000})).stdout.split(' ')[0],sha256)
  await check()
  await adjust('组合变配危险缩盘',{cpuCount:1.75,diskSizeMB:small.diskSizeMB},'disk')
  await check()
  await box.files.remove('/home/user/bounded')
  report.workDisk={baseline,bytes,code,retainedBytes:72*MiB,observed:peak.actual.diskBytes,minimum:peak.minimum.diskSizeMB,sha256}
}

// 仅调整本轮验收工作区的 CPU 分额。写入和还原都比较原值，避免覆盖其他配额变动。
async function restricted(fn){
  const path='teams/demo/quota'
  const prior=(await user.ui(path)).overrides.cpuCount??null
  const change=(cpuCount,expected)=>user.ui(path,{limits:{cpuCount},expected:{cpuCount:expected}},'PATCH')
  await change(1,prior)
  try{
    assert.equal((await user.ui(path)).overrides.cpuCount,1)
    await fn()
  }finally{
    await change(prior,1)
    assert.equal((await user.ui(path)).overrides.cpuCount??null,prior)
  }
}
async function send(base,who,method,path,body){
  const r=await fetch(base+endpoint()+path,{method,redirect:'error',signal:AbortSignal.timeout(240000),
    headers:{'x-api-key':who.opts.apiKey,'content-type':'application/json'},body:JSON.stringify(body)})
  return {status:r.status,requestID:r.headers.get('x-request-id'),body:await r.json()}
}
const resize=(expected,patch,base=root,who=user)=>send(base,who,'PATCH','/resources',{...patch,expected})
function denied(r,status,reason){
  assert.equal(r.status,status)
  assert.equal(r.body.reason,reason)
  if(status===429)assert.equal(r.body.metric,'cpuCount')
}


function evidence({row,reservation,runtime}){
  const {generation,revision,desired,actual,minimum}=row
  return {generation,revision,desired,actual,minimum,reservation,runtime}
}
async function adjust(name,changes,mode='apply'){
  report.step=name
  const start=await marker()
  const prior=await inspect(), from=shape(prior), race=mode==='race'
  assert.deepEqual(from,spans.at(-1).shape)
  assert.deepEqual(shape(prior.actual),from)
  assert.equal(prior.actual.oom,0)
  const targets=race?changes:[changes]
  if(race){
    // SDK 访问也会更新会话版本，先完成写入标记，再让两个 API 读取同一版本并携带同一旧规格。
    const second=await send(replica,user,'GET','')
    assert.equal(second.status,200)
    assert.equal(second.body.revision,prior.revision)
    assert.deepEqual(shape(second.body),from)
  }
  const [settled,apiMs]=await timed(()=>Promise.allSettled(targets.map((patch,i)=>
    resize(from,patch,i?replica:root,mode==='foreign'?other:user))))
  const results=settled.map(r=>{if(r.status==='rejected')throw r.reason;return r.value})
  const attempts=results.map(({status,requestID,body},i)=>({target:{...from,...targets[i]},status,requestID,
    reason:body.reason,metric:body.metric}))
  // 先保存变配回执。若后续探针因对账尚未完成而失败，报告仍能指出原始请求的结果。
  report.pending={name,from,start,apiMs,attempts}
  const end=await marker()
  const index=race?results.findIndex(r=>r.status===200):0
  if(race){
    assert.deepEqual(results.map(r=>r.status).sort(),[200,409])
    const loser=results[1-index]
    denied(loser,409,'conflict')
    assert.match(loser.body.message,/规格已变化/)
    assert.notEqual(loser.requestID,results[index].requestID)
  }
  const r=results[index], target={...from,...targets[index]}
  const applied=mode==='apply'||race
  if(applied)assert.equal(r.status,200,name+' '+r.body.reason)
  else if(mode==='foreign')denied(r,404,'not_found')
  else if(mode==='quota')denied(r,429,'team_quota')
  else {
    denied(r,409,'conflict')
    assert.match(r.body.message,mode==='memory'?/内存/:/工作盘/)
  }
  const expected=applied?target:from
  const after=await verify(expected)
  const record=after.row.lastResize
  const prev=report.rounds.at(-1)
  const previousRuntime=prev?.after.runtime??first
  const previousBilling=prev?.billing??report.initial.billing
  // 同一 Pod 的 CPU/内存由一次 spec 写入生效。单独调盘、准入拒绝和并发败者不应额外提交。
  const computeChanged=from.cpuCount!==expected.cpuCount||from.memoryMB!==expected.memoryMB
  assert.equal(after.runtime.podGeneration,previousRuntime.podGeneration+Number(computeChanged))
  if(mode==='foreign'){
    assert.deepEqual(record,prior.lastResize)
  }else{
    assert.ok(r.requestID)
    assert.equal(record.requestID,r.requestID)
    assert.deepEqual(record.before,from)
    assert.deepEqual(record.target,target)
    assert.equal(record.outcome,applied?'applied':mode==='quota'?'refused':'rolled_back')
    if(applied){
      assert.equal(r.body.lastResize.requestID,record.requestID)
      assert.equal(r.body.lastResize.outcome,record.outcome)
      assert.deepEqual(r.body.desired,expected)
      assert.deepEqual(shape(r.body.actual),expected)
      assert.equal(record.reason,null)
    }else assert.equal(record.reason,r.body.message)
    if(mode==='quota')assert.equal(record.pauseWindowMs,null)
    else{
      // 真实冻结前会关闭旧段。拒绝危险缩容后仅可续记原规格，准入失败/竞争败者不能多开一段。
      assert.ok(record.pauseWindowMs>0&&record.pauseWindowMs<=record.durationMs+1)
      spans.at(-1).requestID=record.requestID
      spans.push({kind:'running',shape:expected})
    }
  }
  const cost=await billing()
  cost.hourlyChange=cost.hourly-previousBilling.hourly
  if(cost.segment>previousBilling.segment){
    const [old,current]=report.billing.segments.slice(-2)
    cost.unbilledMs=(current.since-old.until)*1000
    assert.ok(cost.unbilledMs+1>=record.pauseWindowMs,'计费段覆盖了冻结窗口')
  }
  report.rounds.push({name,start,end,apiMs,from,to:expected,attempts,record,
    before:{revision:prior.revision,actual:prior.actual,minimum:prior.minimum},after:evidence(after),
    segmentBefore:previousBilling.segment,billing:cost})
  delete report.pending
  console.log(name,attempts.map(a=>a.status).join('/'),apiMs+' ms')
  return expected
}


function resizeEvents(){
  // 事件可能已被聚合，只记录观测到的变化。成功判定仍以 Pod、cgroup 及连续写入为准。
  const res=spawnSync(env.OPENSANDBOX_KUBECTL||'kubectl',['--request-timeout=20s','-n',ns,'get','events',
    '--field-selector','involvedObject.uid='+first.identity.pod,'-o','json'],{encoding:'utf8',timeout:26000})
  assert.ifError(res.error)
  assert.equal(res.status,0,'读取本次变配事件失败')
  return JSON.parse(res.stdout).items.filter(e=>e.involvedObject.uid===first.identity.pod&&
    ['ResizeStarted','ResizeError','ResizeCompleted'].includes(e.reason)).map(e=>({
      at:e.lastTimestamp||e.eventTime,kind:e.reason,
      generation:Number(e.message.match(/"generation":\s*(\d+)/)?.[1])||null,
      memoryBlocked:e.message.includes('cannot decrease memory limits')
    })).sort((a,b)=>a.at.localeCompare(b.at))
}

async function pausedResize(winner){
  report.step='暂停态改配'
  const opts={language:'javascript',timeoutMs:220000,requestTimeoutMs:235000}
  const sentinel=await box.runCode('const saved=41;saved',opts)
  assert.ok(!sentinel.error)
  assert.equal(sentinel.text,'41')
  assert.ok(await box.pause({mode:'full',requestTimeoutMs:230000}))
  const cold=await verify(winner,'paused')
  const bytes=cold.row.snapshotBytes
  spans.push({kind:'paused',bytes})
  const retained=await billing()
  const [r,apiMs]=await timed(()=>resize(winner,large))
  assert.equal(r.status,200)
  const record=r.body.lastResize
  assert.equal(record.outcome,'deferred')
  assert.equal(record.requestID,r.requestID)
  assert.deepEqual(record.before,winner)
  assert.deepEqual(record.target,large)
  assert.equal(record.pauseWindowMs,null)
  const pending=await verify(large,'paused')
  assert.equal(pending.row.snapshotBytes,bytes)
  assert.equal(pending.row.lastResize.requestID,r.requestID)
  report.deferred={apiMs,record,bytes,captured:cold.row.captured,reservation:pending.reservation,retained,billing:await billing()}
  // 此时尚无执行 Pod。缩紧配额后即使有有效恢复点，也不能按已保存的目标绕过准入。
  report.step='恢复重新准入'
  await restricted(async()=>{
    const refused=await send(replica,user,'POST','/connect',{timeout:1200})
    denied(refused,429,'team_quota')
    const blocked=await verify(large,'paused')
    assert.equal(blocked.row.snapshotBytes,bytes)
    report.deniedWake={status:refused.status,reason:refused.body.reason,metric:refused.body.metric,billing:await billing()}
  })
  report.step='深停后按新规格恢复'
  // 原始调用显式指定总期限，冷唤醒耗尽预算时必须拒绝执行。后续读取检测是否发生副作用。
  const timeout=await fetch(root+'/execute',{method:'POST',redirect:'error',signal:AbortSignal.timeout(235000),
    headers:{'content-type':'application/json',...guestHeaders()},
    body:JSON.stringify({language:'javascript',code:'globalThis.expired=1',seconds:.1})})
  assert.equal(timeout.status,504)
  assert.equal((await timeout.json()).reason,'deadline')
  report.expiredHttp=timeout.status
  const next=await box.runCode('saved+1+(globalThis.expired||0)',opts)
  assert.ok(!next.error)
  assert.equal(next.text,'42')
  const restored=await verify(large,'running',false)
  assert.equal(restored.row.generation,generation+1)
  assert.notEqual(restored.runtime.identity.pod,first.identity.pod)
  assert.equal(digest(await sequence(report.bytes)),report.sha256)
  assert.deepEqual(JSON.parse(await read('finished')),{n:report.records,offset:report.bytes,sha256:report.sha256})
  spans.push({kind:'running',shape:large})
  report.restored={...evidence(restored),billing:await billing()}
}

const failures=[]
try{
  report.step='启动沙箱和持久写入者'
  sid=(await user.api('/sandboxes',{...small,timeout:1200,idleSeconds:900})).sandboxID
  box=await Sandbox.connect(sid,{...user.opts,timeoutMs:1200000})
  const initial=await verify(small)
  assert.equal(initial.row.clientID,'demo')
  first=initial.runtime
  generation=initial.row.generation
  spans.push({kind:'running',shape:small})
  report.initial={...evidence(initial),billing:await billing()}
  writerPID=await startJob('writer.cjs',writer)
  await adjust('跨工作区拒绝',{cpuCount:1.25},'foreign')
  await restricted(()=>adjust('CPU 配额不足',{cpuCount:1.25},'quota'))
  await adjust('CPU 上调',{cpuCount:large.cpuCount})
  await adjust('内存上调',{memoryMB:large.memoryMB})
  report.step='建立内存工作集'
  await pressureMemory()
  await adjust('释放工作集后立即下调内存',{memoryMB:small.memoryMB})
  await adjust('内存恢复高档',{memoryMB:large.memoryMB})
  await adjust('工作盘上调',{diskSizeMB:large.diskSizeMB})
  report.step='验证工作盘可写上限'
  await pressureDisk()
  await adjust('CPU 下调',{cpuCount:small.cpuCount})
  await adjust('内存下调',{memoryMB:small.memoryMB})
  await adjust('工作盘下调',{diskSizeMB:small.diskSizeMB})
  await adjust('组合上调',large)
  await adjust('组合下调',small)
  const winner=await adjust('同旧规格双 API 竞争',[
    {cpuCount:1.25,memoryMB:512,diskSizeMB:96},{cpuCount:1.5,memoryMB:640,diskSizeMB:112}
  ],'race')
  report.step='核对完整写入序列'
  await checkWriter()
  report.resizeEvents=resizeEvents()
  await pausedResize(winner)
  report.step='清理与最终计费'
}catch(err){
  failures.push(err)
}finally{
  // 测试与回收错误分别保留。删除、归还配额、最终账单和注销任一失败都不能产出成功报告。
  try{
    if(sid){
      await user.api(endpoint(),undefined,'DELETE')
      pod(null)
      await quota(small,'deleted')
      if(!failures.length)await billing(true)
    }
  }catch(err){failures.push(err)}
  const exits=await Promise.allSettled([user.logout(),other.logout()])
  for(const r of exits)if(r.status==='rejected')failures.push(r.reason)
  report.passed=failures.length===0
  if(report.passed)report.step='完成'
  save('ack-live',report)
}
if(failures.length)throw new AggregateError(failures,'J06 失败 · '+report.step)
console.log('PASS J06 在线变配、拒绝与恢复，连续写入',report.records,'条，最大间隔',report.maxObservedGapMs,'ms，计量',spans.length,'段')
