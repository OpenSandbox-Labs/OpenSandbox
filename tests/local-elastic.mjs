// 只在隔离的本机 gVisor 测试空间调整额度。SDK 产生负载，规格从宿主 cgroup 独立取证。
import { readFileSync, existsSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, sleep, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.notEqual(process.env.OPENSANDBOX_EXECUTOR,'kubernetes')
const user=await client()
const admin=await client('admin')
const savings=async()=> (await admin.ui('pools')).find(p=>p.id==='pool-local').settledSavings
const initialSavings=await savings()
assert.equal((await user.ui('me')).autoscalingEngine,'local-cgroup')
const before=await user.ui('quota')
const overrides=q=>q.teams.find(t=>t.id==='demo').overrides
assert.deepEqual(overrides(before),{})
const limit=limits=>user.ui('teams/demo/quota',{limits},'PATCH')
const min={cpuCount:.5,memoryMB:512},max={cpuCount:1,memoryMB:1024}
const create=ceiling=>user.api('/sandboxes',{autoscaling:{min,max:ceiling},diskSizeMB:64,timeout:600,idleSeconds:600},'POST',{},[400,429])
const report={timeUTC:new Date().toISOString(),min,max,denials:[],samples:[],passed:false}
const marker=randomUUID(),start=performance.now()
let sid,box,lastBeat,completed=false
const write=(name,value)=>box.files.write('/home/user/'+name,value)
const read=name=>box.files.read('/home/user/'+name)
const group=()=>'/sys/fs/cgroup/'+sid
const counter=name=>readFileSync(group()+'/'+name,'utf8').trim()

async function quota(active){
  const q=await user.quota()
  const delta=Object.fromEntries(['sessions','active','cpuCount','memoryMB','diskSizeMB'].map(k=>[k,q[k]-before.usage[k]]))
  assert.deepEqual(delta,{sessions:active,active,cpuCount:max.cpuCount*active,memoryMB:max.memoryMB*active,diskSizeMB:64*active})
  return delta
}

// 心跳 ID 只留在常驻进程内存里。独立子进程退出后整块释放内存，不依赖 GC。
const writer=`
const fs=require('node:fs'),{spawn}=require('node:child_process')
const id=require('node:crypto').randomUUID()
let tick=0, child
setInterval(()=>{
  const target=Number(fs.readFileSync('pressure','utf8'))
  if(target&&!child){
    child=spawn(process.execPath,['load.cjs',String(target)])
    child.on('exit',()=>{if(!child.killed)process.exit(1);child=null})
  }else if(!target&&child)child.kill()
  fs.writeFileSync('beat.tmp',JSON.stringify({id,tick:++tick,busy:!!child}))
  fs.renameSync('beat.tmp','beat')
},500)`
const load=`
const bytes=Buffer.alloc(Number(process.argv[2])*1048576,1)
for(;;)bytes[0]++`
async function checkpoint(busy){
  const beat=await until(async()=>{
    if(!await box.files.exists('/home/user/beat'))return false
    const b=JSON.parse(await read('beat'))
    return b.busy===busy&&b.tick>(lastBeat?.tick??0)&&b
  },'后台进程心跳',30)
  assert.ok(!lastBeat||lastBeat.id===beat.id,'常驻进程被替换')
  lastBeat=beat
  assert.equal(await read('marker'),marker)
  await quota(1)
  return beat.tick
}
async function observe(phase,expected){
  return until(async()=>{
    const [quota,period]=counter('cpu.max').split(' ').map(Number)
    const cpuCount=quota/period,memoryMB=Number(counter('memory.max'))/1048576
    const usedMB=Math.ceil(Number(counter('memory.current'))/1048576)
    const sample={phase,seconds:Math.round((performance.now()-start)/1000),cpuCount,memoryMB,usedMB}
    report.samples.push(sample)
    assert.ok(cpuCount>=min.cpuCount&&cpuCount<=max.cpuCount)
    assert.ok(memoryMB>=min.memoryMB&&memoryMB<=max.memoryMB)
    assert.match(counter('memory.events'),/^oom_kill 0$/m)
    const row=await user.api('/sandboxes/'+sid)
    assert.deepEqual(row.autoscaling,{min,max})
    if(cpuCount===expected.cpuCount&&memoryMB===expected.memoryMB&&row.cpuCount===cpuCount&&row.memoryMB===memoryMB)return sample
    await sleep(1500)
  },phase,100)
}
try{
  await limit(max)
  for(const ceiling of [min,{...max,cpuCount:.25},{...max,memoryMB:256}]){
    const denial=await create(ceiling)
    if(denial.sandboxID)await user.remove(denial.sandboxID)
    assert.equal(denial.reason,'invalid')
    report.denials.push({ceiling,reason:denial.reason})
    await quota(0)
  }
  for(const [metric,value] of [['cpuCount',1.25],['memoryMB',1152]]){
    const denial=await create({...max,[metric]:value})
    if(denial.sandboxID)await user.remove(denial.sandboxID)
    assert.equal(denial.reason,'team_quota')
    assert.equal(denial.metric,metric)
    report.denials.push({metric,reason:denial.reason})
    await quota(0)
  }
  sid=(await create(max)).sandboxID
  assert.match(sid,/^rl-[a-f0-9]{20}$/)
  report.reserved=await quota(1)
  await assert.rejects(user.api('/sandboxes/'+sid+'/resources',{cpuCount:.75},'PATCH'),e=>e.status===409)
  box=await Sandbox.connect(sid,{...user.opts,timeoutMs:600000})
  await write('marker',marker)
  await write('pressure','0')
  await write('writer.cjs',writer)
  await write('load.cjs',load)
  const job=await box.commands.run('exec node writer.cjs',{background:true,timeoutMs:0})
  await job.disconnect()
  report.lowTick=await checkpoint(false)
  report.low=await observe('low',min)
  // 用实测基线扣除 runsc 和常驻进程占用，给施压子进程的自身开销留出空间。
  const target=Math.floor(min.memoryMB*.73)-report.low.usedMB
  assert.ok(target>0)
  await write('pressure',String(target))
  await checkpoint(true)
  report.high=await observe('load',max)
  await sleep(6000)
  report.highTick=await checkpoint(true)
  await observe('hold',max)
  await write('pressure','0')
  await checkpoint(false)
  report.released=await observe('release',min)
  report.finalTick=await checkpoint(false)
  report.changes=(await user.ui('events?q='+sid)).filter(e=>e.sid===sid&&e.action==='local_autoscale').length
  assert.ok(report.changes>=2)
  report.continuity={sameProcess:true,fileIntact:true,oomKills:0}
  // 暂停只释放实际计算，保留上限预留。恢复后让原常驻进程继续写入，验证策略仍然生效。
  assert.ok(await box.pause({mode:'full'}))
  await until(()=>!existsSync(group()),'暂停释放 cgroup',30)
  const paused=await user.quota()
  assert.equal(paused.active,before.usage.active)
  assert.equal(paused.cpuCount-before.usage.cpuCount,max.cpuCount)
  assert.equal(paused.memoryMB-before.usage.memoryMB,max.memoryMB)
  box=await Sandbox.connect(sid,{...user.opts,timeoutMs:600000})
  report.resumeTick=await checkpoint(false)
  assert.ok(report.resumeTick>report.finalTick)
  // 恢复后文件页缓存可能已释放，须按新 cgroup 基线重新施压，确保跨过 70% 阈值。
  report.resumeLow=await observe('resume-low',min)
  const resumeTarget=Math.floor(min.memoryMB*.77)-report.resumeLow.usedMB
  assert.ok(resumeTarget>0)
  await write('pressure',String(resumeTarget))
  await checkpoint(true)
  report.resumeHigh=await observe('resume-load',max)
  // 至少一个低规格运行段已在扩容时结算，暂停期间不计入 CPU、内存节省。
  const settled=await savings()
  assert.ok(settled.cpuHours>(initialSavings?.cpuHours??0))
  assert.ok(settled.memoryGiBHours>(initialSavings?.memoryGiBHours??0))
  report.settledSavings=settled
  report.pauseReleasedCompute=true
  completed=true
}finally{
  try{
    try{
      if(sid)await user.remove(sid)
    }finally{
      await limit({cpuCount:null,memoryMB:null})
    }
    if(sid)await until(()=>!existsSync(group()),'cgroup 回收',30)
    report.after=await quota(0)
    assert.deepEqual(overrides(await user.ui('quota')),overrides(before))
    report.passed=completed
  }finally{
    save('local-elastic',report)
  }
}
console.log('PASS 本机自动弹性',report.low,report.high,report.released,report.continuity)
