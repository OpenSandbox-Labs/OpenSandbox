import { reserveSlots } from './cost-node.mjs'
// 只测本机独立验收空间。每档从零并发开始，保留镜像和宿主页缓存。
import { Sandbox } from '@e2b/code-interpreter'
import { existsSync, readFileSync, statfsSync } from 'node:fs'
import { arch, availableParallelism, cpus, release, totalmem } from 'node:os'
import { join } from 'node:path'
import { assert, client, save, sleep, until, workPath } from './runtime.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const root = join(env.OPENSANDBOX_STATE, 'runs', env.OPENSANDBOX_NAMESPACE, 'worker', env.OPENSANDBOX_NODE || 'node-local')
const read = path => readFileSync(path, 'utf8').trim()
const workloads = (env.DENSITY_WORKLOADS ?? 'base').split(',')
const steps = (env.DENSITY_STEPS ?? '1,2').split(',').map(Number)
const holdSeconds = Number(env.DENSITY_HOLD_SECONDS ?? 5)
assert.ok(new Set(workloads).size === workloads.length && workloads.every(w => ['base','python','node','browser'].includes(w)))
assert.ok(steps.every((n,i) => Number.isInteger(n) && n > (steps[i-1] ?? 0) && n <= 64))
assert.ok(Number.isInteger(holdSeconds) && holdSeconds >= 2 && holdSeconds <= 60)
const user = await client(), admin = await client('admin')
const shape = {cpuCount:0.25,memoryMB:256,diskSizeMB:64}
const browserShape = {cpuCount:1,memoryMB:768,diskSizeMB:128}
let template
const report = {
  timeUTC:new Date().toISOString(), workloads, steps, holdSeconds,
  host:{ kernel:release(), arch:arch(), cpu:cpus()[0].model, parallelism:availableParallelism(),
    memoryBytes:totalmem(), node:process.version, image:read('.cache/image'), cache:'uncontrolled, no prewarm' },
  levels:[], highestPassed:{},
}
const MiB = 2**20
function capacity() {
  const fs = statfsSync(root)
  const psi = key => Number(read('/proc/pressure/'+key).match(/^some avg10=([\d.]+)/)[1])
  return { availableMB:Number(read('/proc/meminfo').match(/^MemAvailable:\s+(\d+)/m)[1])/1024,
    freeDiskMB:fs.bavail*fs.bsize/MiB, memoryPsi:psi('memory'), ioPsi:psi('io'), cpuPsi:psi('cpu') }
}
// 节点策略和宿主安全线分别记录。只申请租户额度，不调整节点上限、预留或超卖率。
function guard(level,host,remaining=0) {
  const reasons = []
  if(host.availableMB < 1024 + remaining*(level.shape.memoryMB+128)) reasons.push('host.memoryReserve')
  if(host.freeDiskMB < 2048 + remaining*(level.shape.diskSizeMB+128)) reasons.push('host.diskReserve')
  if(host.memoryPsi>=5) reasons.push('host.memoryPressure')
  if(host.ioPsi>=20) reasons.push('host.ioPressure')
  if(host.cpuPsi>=80) reasons.push('host.cpuPressure')
  if(reasons.length) level.boundary={reasons,host}
}
async function prepare(level) {
  const {count,shape} = level
  const node = (await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id===(env.OPENSANDBOX_NODE||'node-local'))
  level.nodeRemaining=node.remaining
  const reasons=[]
  for(const [metric,per] of Object.entries({active:1,...shape})) {
    assert.ok(Number.isFinite(node.remaining[metric]))
    if(node.remaining[metric]<count*per) reasons.push('node.'+metric)
  }
  if(count*shape.cpuCount>availableParallelism()) reasons.push('host.cpuCount')
  guard(level,level.before,count)
  if(reasons.length) level.boundary={reasons:[...reasons,...(level.boundary?.reasons||[])]}
  if(level.boundary) return
  const {limits,usage}=await user.ui('quota')
  level.approvals=[]
  for(const [metric,per] of Object.entries({sessions:1,active:1,concurrency:1,coresPerMinute:shape.cpuCount,...shape})) {
    // 常驻输出流持续占并发，另给创建和销毁请求预留四路。
    const target=Math.ceil(usage[metric]+count*per)+(metric==='concurrency'?4:0)
    assert.ok(Number.isFinite(target))
    if(target<=limits[metric]) continue
    const app=await user.ui('applications',{metric,target,reason:'单机密度验收'})
    await admin.ui('applications/'+app.id,{status:'approved',review:'一次性测试空间'})
    level.approvals.push({metric,target})
  }
}
function stats(values) {
  values.sort((a,b)=>a-b)
  const p = q => values[Math.ceil(values.length*q)-1] ?? null
  return { n:values.length, p50:p(.5), p95:p(.95), p99:p(.99) }
}
function footprint(s) {
  const fs = statfsSync(s.work)
  assert.ok(existsSync(s.group+'/memory.current'))
  return { memoryBytes:Number(read(s.group+'/memory.current')), workUsedBytes:(fs.blocks-fs.bfree)*fs.bsize }
}
const shell = 'while :; do echo tick; sleep 0.5; done'
const commands = {
  base:shell, browser:shell,
  python:'python3 -u -c "import time\nwhile True: print(123); time.sleep(.5)"',
  node:"node -e 'setInterval(()=>console.log(123),500)'",
}
const elapsed = t => Math.round(performance.now()-t)
async function launch(s, workload) {
  s.row.stage="create"
  const start = performance.now()
  s.box = await Sandbox.create(workload==='browser'?'browser':template.id, {...user.opts, timeoutMs:180000})
  s.row.createMs = elapsed(start)
  const sid = s.box.sandboxId
  assert.match(sid,/^rl-[a-f0-9]+$/)
  s.group = '/sys/fs/cgroup/'+sid
  s.dir = join(root,sid)
  s.work = workPath(sid)
  s.row.stage="measure"
  s.row.initial = footprint(s)
  if (workload==='browser') {
    s.row.stage="browserStart"
    s.browser = () => user.api('/sandboxes/'+sid+'/browser')
    const boot = await user.api('/sandboxes/'+sid+'/browser',{action:'start',width:960,height:640})
    assert.equal(boot.running,true)
    s.row.browserVersion = boot.version
  }
  // 持续消费 SDK 输出，避免将仅创建成功或提前退出的解释器计为稳定实例。
  s.row.stage="firstOutput"
  const handle = await s.box.commands.run('dd if=/dev/zero of=density.bin bs=1024 count=1024 2>/dev/null && '+commands[workload], {
    background:true, timeoutMs:150000,
    onStdout:chunk=>{
      if (chunk.trim()) {
        s.row.firstOutputMs ??= elapsed(start)
        s.ticks++
      }
    }
  })
  s.done = handle.wait().then(()=>{s.exited=true},()=>{s.exited=true})
  await until(()=>s.ticks || s.exited,'首输出',15)
  assert.ok(s.ticks && !s.exited)
  s.row.stage="ready"
}
function failure(e,stage) {
  // 不持久化 SDK 的请求体、URL 或异常文本。
  const reason = {
    controlPlaneQuota:'节点信息或租户额度申请失败', create:'SDK 创建失败', measure:'读取工作盘或 cgroup 失败',
    browserStart:'Chromium 未启动', firstOutput:'进程退出或首输出超时', launch:'实例启动未全部成功',
    hold:'保持期进程退出、输出不足或资源采样异常', kill:'SDK 销毁失败', reclaim:'配额、工作盘或 cgroup 未回收',
  }[stage]
  return { stage, reason, name:e.name, status:e.statusCode ?? e.status, line:e.stack?.match(/density\.mjs:(\d+)/)?.[1] }
}
async function quota() {
  const {active,sessions,cpuCount,memoryMB,diskSizeMB,concurrency} = await user.quota()
  return {active,sessions,cpuCount,memoryMB,diskSizeMB,concurrency}
}
async function run(workload,count) {
  const slots=[]
  const level = {workload,count,shape:workload==='browser'?browserShape:shape,passed:false,attempts:[],samples:[],before:capacity(),quotaBefore:await quota()}
  report.levels.push(level)
  let stage='controlPlaneQuota'
  try {
    await prepare(level)
    stage='launch'
    const start = performance.now()
    // 每批最多四个启动请求。累计到目标并发后才开始保持计时。
    while(!level.boundary && slots.length<count) {
      guard(level,capacity(),count-slots.length)
      if(level.boundary) break
      const batch=Array.from({length:Math.min(4,count-slots.length)},()=>({row:{},ticks:0}))
      slots.push(...batch)
      level.attempts.push(...batch.map(s=>s.row))
      await Promise.all(batch.map(s=>launch(s,workload).catch(e=>{s.row.failure=failure(e,s.row.stage)})))
      if(batch.some(s=>s.row.failure)) break
    }
    level.batchMs = elapsed(start)
    level.failedStarts = slots.filter(s=>s.row.failure).length
    level.readyPerSecond = slots.length ? (slots.length-level.failedStarts)*1000/level.batchMs : null
    for (const key of ['createMs','firstOutputMs']) level[key]=stats(slots.map(s=>s.row[key]).filter(Number.isFinite))
    assert.equal(level.failedStarts,0)
    if(level.boundary) return
    stage='hold'
    const hold = performance.now()
    const baseline = slots.map(s=>s.ticks)
    do {
      await sleep(1000)
      const host = capacity()
      guard(level,host)
      if(level.boundary) return
      const instances = slots.map((s,i)=>{
        assert.ok(!s.exited)
        const usage = footprint(s)
        return {...usage, workDeltaBytes:usage.workUsedBytes-s.row.initial.workUsedBytes, ticks:s.ticks-baseline[i]}
      })
      level.samples.push({atMs:elapsed(hold),host,instances})
    } while (elapsed(hold)<holdSeconds*1000)
    for (const s of slots) if (s.browser) assert.equal((await s.browser()).running,true)
    const last = level.samples.at(-1)
    assert.ok(last.instances.every(v=>v.ticks>=holdSeconds))
    // 同机后台进程会扰动 MemAvailable，保留负值。cgroup 账单只用于交叉核对。
    level.hostDeltaBytes = stats(level.samples.map(s=>Math.round((level.before.availableMB-s.host.availableMB)*MiB)))
    level.meanPhysicalBytesPerInstance = Math.round(level.hostDeltaBytes.p50/count)
    const previous = report.levels.findLast(l=>l.workload===workload && l.passed)
    level.marginalPhysicalBytes = Math.round((level.hostDeltaBytes.p50-(previous?.hostDeltaBytes.p50 ?? 0)) /
      (count-(previous?.count ?? 0)))
    level.ticksPerSecond = last.instances.reduce((sum,v)=>sum+v.ticks,0)*1000/last.atMs
    for (const key of ['memoryBytes','workUsedBytes','workDeltaBytes'])
      level[key]=stats(level.samples.flatMap(sample=>sample.instances.map(v=>v[key])))
  } catch(e) { level.failure=failure(e,stage) }
  finally {
    for (let i=0;i<slots.length;i+=4) await Promise.all(slots.slice(i,i+4).filter(s=>s.box).map(async s=>{
      try { await s.box.kill() } catch(e) { s.row.killFailure=failure(e,"kill") }
    }))
    try {
      await until(async()=>{
        level.quotaAfter=await quota()
        return slots.every(s=>!s.group || (!existsSync(s.group) && !existsSync(s.dir) && !existsSync(s.work))) &&
          JSON.stringify(level.quotaBefore)===JSON.stringify(level.quotaAfter)
      },'资源回收',30)
      level.cleaned=true
    } catch(e) { level.cleaned=false; level.cleanupFailure=failure(e,"reclaim") }
    level.after=capacity()
    level.cleaned &&= slots.every(s=>!s.row.killFailure)
    level.passed=!level.boundary && !level.failure && level.cleaned
    if (level.passed) report.highestPassed[workload]=count
    save('density',report)
    console.log({workload,count,boundary:level.boundary?.reasons,passed:level.passed,cleaned:level.cleaned,readyPerSecond:level.readyPerSecond})
  }
  return level.passed
}
try {
  await reserveSlots(admin, steps.at(-1))
  if(workloads.some(w=>w!=='browser')) template=await user.ui('templates',{name:'density',...shape})
  for (const workload of workloads) {
    for (const count of steps) {
      if (!await run(workload,count)) {
        const level=report.levels.at(-1)
        assert.ok(level.cleaned,'资源未回收，停止测试')
        if (!level.boundary || !report.highestPassed[workload]) process.exitCode=1
        break
      }
    }
  }
} finally {
  if(template) await user.ui('templates/'+template.id,undefined,'DELETE')
  await Promise.all([user.logout(),admin.logout()])
}
