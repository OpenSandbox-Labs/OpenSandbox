// bash tests/accept.sh density-v19；两个挑战目标各自使用全新验收空间。
import { Sandbox } from '@e2b/code-interpreter'
import { existsSync, readFileSync, statfsSync, appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { arch, availableParallelism, cpus, release, totalmem } from 'node:os'
import { join } from 'node:path'
import { assert, client, save, sleep, until, workPath } from './runtime.mjs'

const env=process.env, MiB=1048576, nodeId=env.OPENSANDBOX_NODE || 'node-local'
assert.match(env.OPENSANDBOX_NAMESPACE || '',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR || 'local','local')
const root=join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'worker',nodeId)
const read=p=>readFileSync(p,'utf8').trim()
const elapsed=t=>Math.floor(performance.now()-t)
const target=env.DENSITY_TARGET || ''
assert.ok(['','idle','light'].includes(target))
const kinds=['base','python','node','browser']
const workloads=target?[target]:(env.DENSITY_WORKLOADS || 'base,python,node,browser,mixed').split(',')
assert.ok(new Set(workloads).size===workloads.length && workloads.every(w=>target || [...kinds,'mixed'].includes(w)))
const steps=target?[target==='idle'?200:100]:(env.DENSITY_STEPS || '1,4,8').split(',').map(Number)
assert.ok(steps.every((n,i)=>Number.isInteger(n) && n>(steps[i-1]||0) && n<=200))
const seconds=Number(env.DENSITY_HOLD_SECONDS ?? (target?3600:10))
assert.ok(Number.isInteger(seconds) && seconds>=2 && seconds<=3600)
// 显式授权的是上限，默认不超卖内存。平台拒绝大于四倍的配置。
// 限制每批创建数以区分持续承载量与瞬时突发上限，不放宽调度准入。
const batchSize=Number(env.DENSITY_BATCH ?? 4)
assert.ok(Number.isInteger(batchSize) && batchSize>=1 && batchSize<=4)
const cpuCap=env.DENSITY_CPU_OVERCOMMIT?Number(env.DENSITY_CPU_OVERCOMMIT):null
assert.ok(cpuCap===null || (cpuCap>=1 && cpuCap<=16))
const memoryCap=Number(env.DENSITY_MEMORY_OVERCOMMIT ?? 1)
assert.ok(memoryCap>=1 && memoryCap<=4,'DENSITY_MEMORY_OVERCOMMIT 应为 1 到 4')
const shape={cpuCount:Number(env.DENSITY_CPU ?? .25),memoryMB:Number(env.DENSITY_MEMORY_MB ?? 128),diskSizeMB:32}
assert.ok([.25,.5,1].includes(shape.cpuCount) && [128,256,512,1024].includes(shape.memoryMB))
const browserShape={cpuCount:1,memoryMB:768,diskSizeMB:128}
const name='density-v19'+(target?'-'+target:'')
const directory=env.OPENSANDBOX_REPORT_DIR || '.cache'
mkdirSync(directory,{recursive:true})
const raw=join(directory,name+'.jsonl')
writeFileSync(raw,'',{mode:0o600})
let user=await client(),admin=await client('admin'),loginTime=performance.now()
// 控制台登录态只有一小时。换票只影响采样和清理，已有 SDK 命令继续使用原 API Key。
async function refreshLogin() {
  if(elapsed(loginTime)<1800000) return
  const old=[user,admin]
  user=await client()
  admin=await client('admin')
  loginTime=performance.now()
  await Promise.all(old.map(c=>c.logout()))
}
const report={timeUTC:new Date().toISOString(),target,steps,workloads,seconds,batchSize,shape,browserShape,memoryCap,
  rpcConnections:Number(env.E2B_ENVD_RPC_CONNECTIONS ?? 200),
  rpcInflight:Number(env.E2B_ENVD_RPC_INFLIGHT_REQUESTS ?? 2000),skipped:[],
  api:'E2B JS SDK',cache:'no flush, no prewarm',raw:name+'.jsonl',
  host:{cpu:cpus()[0].model,parallelism:availableParallelism(),memoryBytes:totalmem(),arch:arch(),kernel:release(),
    node:process.version,image:read('.cache/image')},
  levels:[],highestPassed:{},firstFailure:{}}
const log=data=>appendFileSync(raw,JSON.stringify({time:Date.now(),...data})+'\n')
const reason='独占验收空间单机密度实测'
let template
function stats(values) {
  values.sort((a,b)=>a-b)
  const p=q=>values[Math.ceil(values.length*q)-1] ?? null
  return {n:values.length,p50:p(.5),p95:p(.95),p99:p(.99)}
}
function host() {
  const fs=statfsSync(root)
  const psi=k=>Number(read('/proc/pressure/'+k).match(/^some avg10=([\d.]+)/)[1])
  return {availableMB:Number(read('/proc/meminfo').match(/^MemAvailable:\s+(\d+)/m)[1])/1024,
    freeDiskMB:fs.bavail*fs.bsize/MiB,memoryPsi:psi('memory'),cpuPsi:psi('cpu'),ioPsi:psi('io'),
    oomKills:Number(read('/proc/vmstat').match(/^oom_kill (\d+)$/m)[1])}
}
async function node() {
  await refreshLogin()
  const pools=await admin.ui('pools')
  const nodes=pools.flatMap(p=>p.nodes)
  assert.equal(nodes.length,1)
  const [n]=nodes
  assert.equal(n.id,nodeId)
  const {limits,remaining,allocated,heartbeat,online,effectiveOvercommit,revision,pool}=n
  const p=n.health.memoryPressure
  return {limits,remaining,allocated,heartbeat,online,effectiveOvercommit,revision,pool,snapshotReserveBytes:n.snapshotReserveBytes,
    pressure:p && {stage:p.stage,availableBytes:p.availableBytes,totalBytes:p.totalBytes,headroomBytes:p.headroomBytes,migrating:p.migrating,usedPercent:p.usedPercent,observedAt:p.observedAt}}
}
function demand(kinds) {
  const sum={active:kinds.length,cpuCount:0,memoryMB:0,diskSizeMB:0}
  for(const k of kinds) {
    const spec=k==='browser'?browserShape:shape
    for(const key of Object.keys(spec)) sum[key]+=spec[key]
  }
  return sum
}
function layout(workload,count) {
  return Array.from({length:count},(_,i)=>workload==='mixed'?kinds[i%4]:workload)
}
function physicalMB(h,n) {
  const p=n.pressure
  if(!p || !Number.isFinite(p.availableBytes) || !(p.totalBytes>0)) return 0
  return Math.min(h.availableMB-1024,Math.min(p.availableBytes-p.totalBytes/20,p.headroomBytes??Infinity)/MiB-1024)
}
function ratio(need,base,reserve,cap) {
  return Math.min(cap,Math.max(1,Math.ceil(100*need/(base*(1-reserve/100)))/100))
}
async function configure() {
  // 首次注册的心跳还没有物理内存采样，等监控线程上报，缺测时不开放准入。
  let n=await node()
  for(let i=0;i<15 && (!n.pressure || n.pressure.stage==='unknown');i++) {
    await sleep(1000)
    n=await node()
  }
  report.originalNode=n
  assert.ok(n.online && n.allocated.active===0)
  const count=steps.at(-1), h=host()
  const requests=workloads.map(w=>demand(layout(w,count)))
  const peak=k=>Math.max(...requests.map(d=>d[k]))
  // 仅在独占测试库声明宿主和父组都能提供的容量。节点 reservePercent 原样保留。
  const reserve=n.limits.reservePercent ?? 0
  const declared=key=>Math.ceil(peak(key)/(1-reserve/100))
  const limits={active:count,cpuCount:Math.min(availableParallelism(),n.limits.cpuCount),
    memoryMB:Math.floor(Math.min(physicalMB(h,n),declared('memoryMB'))),
    diskSizeMB:Math.floor(Math.min(h.freeDiskMB-2048,declared('diskSizeMB')))}
  if(limits.memoryMB<128 || limits.diskSizeMB<16) return
  await admin.ui('nodes/'+nodeId,{revision:n.revision,reason,limits},'PATCH')
  const overcommit=report.requestedOvercommit={
    cpu:cpuCap ?? ratio(peak('cpuCount'),limits.cpuCount,reserve,16),
    // 以管理员实际配置的倍率压测。有效倍率由调度器持续按实测水位收紧。
    memory:memoryCap,disk:1}
  await admin.ui('pools/'+n.pool,{reason,overcommit},'PATCH')
  report.testNode=await node()
}
async function approve(level) {
  const {limits,usage}=await user.ui('quota')
  level.approvals=[]
  const required={}
  for(const [metric,amount] of Object.entries({...level.demand,sessions:level.count,concurrency:level.count+4,coresPerMinute:level.demand.cpuCount})) {
    const target=Math.ceil(usage[metric]+amount)
    assert.ok(Number.isFinite(target))
    required[metric]=target
    if(target<=limits[metric]) continue
    const app=await user.ui('applications',{metric,target,reason})
    await admin.ui('applications/'+app.id,{status:'approved',review:reason})
    level.approvals.push({metric,target})
  }
  const approved=await user.ui('quota')
  level.limits=approved.limits
  for(const [metric,amount] of Object.entries(required))
    if(!(level.limits[metric]>=amount)) level.boundary.push('tenant.'+metric)
  // 登录默认工作区，分项并发不能因账号获批就假定已同步放开。
  if(approved.teams?.length===1) {
    const team=approved.teams[0]
    level.teamLimits=team.limits
    for(const [metric,amount] of Object.entries({...level.demand,sessions:level.count,
      concurrency:level.count+4,commandConcurrency:level.count,createConcurrency:Math.min(batchSize,level.count)}))
      if(!(team.limits[metric]>=amount)) level.boundary.push('team.'+metric)
  }
}
// 每批最多四个启动请求，资源声明按整档校验，物理余量按下一批检查并持续采样。
function boundary(h,n,pending,before) {
  const reasons=[]
  if(!n.online || Date.now()/1000-n.heartbeat>15) reasons.push('worker.heartbeat')
  const p=n.pressure
  if(!p || !['normal','reclaim'].includes(p.stage) || p.migrating || !(p.usedPercent<80) ||
    !(Date.now()/1000-p.observedAt<=15 && Date.now()/1000-p.observedAt>=-2)) reasons.push('worker.pressure')
  for(const [metric,v] of Object.entries(demand(pending))) {
    if(!(n.remaining[metric]>=v)) reasons.push('node.'+metric)
  }
  const batch=demand(pending.slice(0,batchSize))
  if(physicalMB(h,n)<batch.memoryMB+batch.active*64) reasons.push('host.memoryReserve')
  // 保留已分配实例的完整副本和下一批并行捕获峰值，调度器仍逐个带锁复核。
  const occupiedMB=(n.snapshotReserveBytes??(384*MiB*n.allocated.active))/MiB
  if(h.freeDiskMB<Math.max(2048,occupiedMB+384*batch.active)+batch.diskSizeMB) reasons.push('host.diskReserve')
  if(h.memoryPsi>=5 || h.cpuPsi>=80 || h.ioPsi>=20) reasons.push('host.psi')
  if(h.oomKills!==before.oomKills) reasons.push('host.oomKill')
  return reasons
}
const commands={
  base:'while :; do echo tick; sleep 1; done',
  python:'python3 -u -c "import time\nwhile True: print(123); time.sleep(1)"',
  node:"node -e 'console.log(123); setInterval(()=>console.log(123),1000)'",
  idle:'python3 -u -c "import time\nwhile True: print(123); time.sleep(10)"',
  light:'python3 -u -c "import time,hashlib\nx=bytes(65536)\nwhile True:\n for i in range(16): x=hashlib.sha256(x).digest()+x[32:]\n print(123); time.sleep(1)"'
}
commands.browser=commands.base
function failure(e,stage) {
  // 不把 SDK 请求内容和凭据带进报告。仅按白名单标识识别服务端拒绝维度。
  const detail=String(e.message).match(/coresPerMinute|concurrency|cpuCount|memoryMB|diskSizeMB|storageFree|memoryAvailable|active|sessions|quota|配额|容量|超时|压力/i)?.[0]
  return {stage,detail,status:e.status ?? e.statusCode,name:e.name,line:e.stack?.match(/density-v19.mjs:(\d+)/)?.[1]}
}
async function launch(slot) {
  const r=slot.row, start=performance.now()
  r.stage='create'
  const timeoutMs=(seconds+900)*1000
  const box=slot.box=await Sandbox.create(r.kind==='browser'?'browser':template.id,{...user.opts,timeoutMs})
  r.createMs=elapsed(start)
  const id=box.sandboxId
  assert.match(id,/^rl-[a-f0-9]+$/)
  slot.group='/sys/fs/cgroup/'+id
  slot.dir=join(root,id)
  slot.work=workPath(id)
  if(r.kind==='browser') {
    r.stage='chromium'
    slot.browser=()=>user.api('/sandboxes/'+id+'/browser')
    const boot=await user.api('/sandboxes/'+id+'/browser',{action:'start',width:960,height:640})
    assert.equal(boot.running,true)
    r.version=boot.version
  }
  r.stage='firstOutput'
  const handle=await box.commands.run(commands[r.kind],{background:true,timeoutMs,onStdout:chunk=>{
    if(!chunk.trim()) return
    r.firstOutputMs ??= elapsed(start)
    slot.last=performance.now()
    slot.ticks++
  }})
  handle.wait().then(()=>{slot.exited=true},()=>{slot.exited=true})
  await until(()=>slot.ticks || slot.exited,'首输出',20)
  assert.ok(slot.ticks && !slot.exited)
  r.stage='ready'
}
function sample(slot) {
  const path=slot.group
  const events=read(path+'/memory.events')
  const fs=statfsSync(slot.work)
  return {ticks:slot.ticks,gapMs:elapsed(slot.last),exited:!!slot.exited,
    memoryBytes:Number(read(path+'/memory.current')),workBytes:(fs.blocks-fs.bfree)*fs.bsize,
    oom:Number(events.match(/^oom (\d+)$/m)[1]),oomKill:Number(events.match(/^oom_kill (\d+)$/m)[1])}
}
async function quota() {
  const {active,sessions,cpuCount,memoryMB,diskSizeMB,concurrency}=await user.quota()
  return {active,sessions,cpuCount,memoryMB,diskSizeMB,concurrency}
}
async function run(workload,count) {
  const slots=[],plan=layout(workload,count)
  const level={workload,count,demand:demand(plan),before:host(),quotaBefore:await quota(),attempts:[],samples:[]}
  report.levels.push(level)
  let stage='node',hold
  const started=performance.now()
  let waits=0
  try {
    const initial=level.node=await node()
    level.boundary=boundary(level.before,initial,plan,level.before)
    if(report.rpcConnections<count || (report.rpcInflight>0 && report.rpcInflight<count))
      level.boundary.push('client.rpcLimit')
    if(level.boundary.length) return
    stage='tenantQuota'
    await approve(level)
    if(level.boundary.length) return
    stage='launch'
    const start=performance.now()
    while(slots.length<count) {
      const n=await node(),h=host()
      // 初次已核实整档声明量。启动期间只向调度器请求下一批，CPU 短时收紧时等下一次心跳。
      level.boundary=boundary(h,n,plan.slice(slots.length,slots.length+batchSize),level.before)
      log({workload,count,phase:'launch',launched:slots.length,n,h,boundary:level.boundary})
      if(level.boundary.length===1 && level.boundary[0]==='node.cpuCount' && waits<15) {
        level.admissionWaits=++waits
        await sleep(2500)
        continue
      }
      if(level.boundary.length) return
      const batch=plan.slice(slots.length,slots.length+batchSize).map(kind=>({row:{kind},ticks:0}))
      slots.push(...batch)
      level.attempts.push(...batch.map(s=>s.row))
      await Promise.all(batch.map(s=>launch(s).catch(e=>{s.row.failure=failure(e,s.row.stage)})))
      if(batch.some(s=>s.row.failure)) throw Error('launch')
      if(slots.some(s=>s.exited)) throw Error('exit')
    }
    level.batchMs=elapsed(start)
    stage='hold'
    hold=performance.now()
    const interval=seconds>=120?5000:1000
    const baseline=slots.map(s=>s.ticks)
    do {
      await sleep(Math.min(interval,seconds*1000-elapsed(hold)))
      const n=await node(),h=host()
      const instances=slots.map(sample)
      const atMs=elapsed(hold)
      const missed=instances.filter((v,i)=>v.exited || v.gapMs>(plan[i]==='idle'?25000:6000)).length
      const oom=instances.reduce((sum,v)=>sum+v.oom,0)
      const oomKills=instances.reduce((sum,v)=>sum+v.oomKill,0)
      log({workload,count,phase:'hold',atMs,n,h,instances})
      level.samples.push({atMs,availableMB:h.availableMB,heartbeat:n.heartbeat,active:n.allocated.active,
        missed,oom,oomKills,hostOomKills:h.oomKills-level.before.oomKills})
      level.boundary=boundary(h,n,[],level.before)
      if(oom || oomKills) level.boundary.push('sandbox.oom')
      if(missed) level.boundary.push('process.heartbeat')
      if(n.allocated.active!==count) level.boundary.push('node.activeChanged')
      if(level.boundary.length) return
      if(level.samples.length%12===0) save(name,report)
    } while(elapsed(hold)<seconds*1000)
    level.holdMs=elapsed(hold)
    stage='verify'
    for(const s of slots) if(s.browser) assert.equal((await s.browser()).running,true)
    for(const [i,s] of slots.entries()) {
      s.row.ticks=s.ticks-baseline[i]
      s.row.survived=!s.exited && s.row.ticks>=Math.floor(seconds/(plan[i]==='idle'?10:1)*.8)
    }
    assert.ok(slots.every(s=>s.row.survived))
  } catch(e) {level.failure=failure(e,stage)}
  finally {
    if(hold) level.holdMs ??= elapsed(hold)
    const ready=level.attempts.filter(r=>r.stage==='ready')
    level.attempted=slots.length
    level.ready=ready.length
    level.startSuccessRate=slots.length?ready.length/slots.length:null
    level.verified=level.attempts.filter(r=>r.survived).length
    level.targetCompletionRate=level.verified/count
    level.createMs=stats(level.attempts.map(r=>r.createMs).filter(Number.isFinite))
    level.firstOutputMs=stats(ready.map(r=>r.firstOutputMs))
    level.byKind={}
    for(const kind of new Set(plan)) {
      const attempts=level.attempts.filter(r=>r.kind===kind)
      const ok=attempts.filter(r=>r.stage==='ready')
      level.byKind[kind]={requested:plan.filter(k=>k===kind).length,attempted:attempts.length,
        ready:ok.length,verified:ok.filter(r=>r.survived).length,firstOutputMs:stats(ok.map(r=>r.firstOutputMs))}
    }
    if(level.batchMs) level.readyPerSecond=level.ready*1000/level.batchMs
    // 整机 MemAvailable 的变化包含控制面和背景噪声；负数保留，不把账单或 RSS 加总当作物理页。
    level.hostDeltaBytes=stats(level.samples.map(v=>Math.round((level.before.availableMB-v.availableMB)*MiB)))
    if(level.hostDeltaBytes.n) level.meanPhysicalBytesPerInstance=Math.round(level.hostDeltaBytes.p50/count)
    for(let i=0;i<slots.length;i+=4) await Promise.all(slots.slice(i,i+4).filter(s=>s.box).map(async s=>{
      try { await s.box.kill() } catch(e) {s.row.killFailure=failure(e,'kill')}
    }))
    try {
      await until(async()=>{
        level.quotaAfter=await quota()
        return slots.every(s=>!s.group || (!existsSync(s.group) && !existsSync(s.dir) && !existsSync(s.work))) &&
          JSON.stringify(level.quotaBefore)===JSON.stringify(level.quotaAfter)
      },'回收',60)
      level.cleaned=slots.every(s=>!s.row.killFailure)
    } catch(e) {level.cleaned=false;level.cleanupFailure=failure(e,'reclaim')}
    level.after=host()
    level.hostOomKills=level.after.oomKills-level.before.oomKills
    level.passed=level.cleaned && !level.failure && !level.boundary?.length && !level.hostOomKills && level.verified===count
    level.durationMs=elapsed(started)
    if(level.passed) report.highestPassed[workload]=count
    else report.firstFailure[workload]={count,stage,reasons:level.boundary,failure:level.failure,
      firstError:level.attempts.find(r=>r.failure)?.failure,cleaned:level.cleaned,hostOomKills:level.hostOomKills}
    save(name,report)
    console.log({workload,count,passed:level.passed,ready:level.ready,holdMs:level.holdMs,failure:report.firstFailure[workload]})
  }
}
try {
  await configure()
  if(workloads.some(w=>w!=='browser')) {
    template=await user.ui('templates',{name:'density-v19',...shape})
    assert.equal(template.status,'ready',template.lastError)
  }
  for(const workload of workloads) {
    for(const count of steps) {
      if(workload==='mixed' && count<4) continue
      await run(workload,count)
      const l=report.levels.at(-1)
      assert.ok(l.cleaned,'资源未回收')
      if(!l.passed) {
        if(!report.highestPassed[workload] || l.failure || l.holdMs || l.hostOomKills) process.exitCode=1
        if(l.hostOomKills || l.boundary?.some(r=>r.startsWith('host.') || r==='worker.pressure')) throw Error('宿主压力或余量触线，停止加压')
        break
      }
    }
  }
  assert.ok(report.levels.length)
  if(target) {
    const l=report.levels[0]
    report.fullHour=l.passed && l.holdMs>=3600000
    if(target==='idle') report.below30MiB=l.passed && l.meanPhysicalBytesPerInstance>0 && l.meanPhysicalBytesPerInstance<30*MiB
  }
} catch(e) {
  report.failure=failure(e,'suite')
  process.exitCode=1
  console.error(report.failure)
} finally {
  for(const workload of workloads) for(const count of steps) {
    if(report.levels.some(l=>l.workload===workload && l.count===count)) continue
    const reason=workload==='mixed' && count<4?'mixedNeedsFour':report.firstFailure[workload]?'previousBoundary':'suiteStopped'
    report.skipped.push({workload,count,reason})
  }
  if(report.skipped.length) console.log({skipped:report.skipped})
  if(workloads.some(w=>!report.levels.some(l=>l.workload===w))) process.exitCode=1
  try {
    if(template) await user.ui('templates/'+template.id,undefined,'DELETE')
    await Promise.all([user.logout(),admin.logout()])
    report.cleaned=report.levels.every(l=>l.cleaned)
  } finally {save(name,report)}
}
