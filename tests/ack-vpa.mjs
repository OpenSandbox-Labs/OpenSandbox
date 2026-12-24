// 只改隔离工作区额度。压力通过客体进程产生，测试端只读 Kubernetes，不发变配请求。
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, save, sleep, until } from './runtime.mjs'

const env=process.env, ns=env.OPENSANDBOX_K8S_NAMESPACE
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(ns||'',/^[a-z0-9][a-z0-9-]{0,45}$/)
const user=await client(), before=await user.ui('quota')
const team=q=>q.teams.find(t=>t.id==='demo')
const limit=limits=>user.ui('teams/demo/quota',{limits},'PATCH')
const min={cpuCount:0.25,memoryMB:256}, max={cpuCount:1,memoryMB:768}
const create=ceiling=>user.api('/sandboxes',{autoscaling:{min,max:ceiling},diskSizeMB:64,timeout:1800,idleSeconds:1800},'POST',{},[429])
const report={timeUTC:new Date().toISOString(),min,max,denials:[],samples:[],passed:false}
const start=performance.now(), marker=randomUUID()
let sid,box,identity,lastBeat,completed=false
const write=(name,value)=>box.files.write('/home/user/'+name,value)
const read=name=>box.files.read('/home/user/'+name)

function get(kind){
  assert.match(sid,/^rl-[a-f0-9]{20}$/)
  const r=spawnSync(env.OPENSANDBOX_KUBECTL||'kubectl',['--request-timeout=20s','-n',ns,'get',kind,
    'opensandbox-'+sid,'--ignore-not-found','-o','json'],{encoding:'utf8',timeout:26000})
  assert.ifError(r.error)
  assert.equal(r.status,0,'读取 '+kind+' 失败')
  return r.stdout.trim()?JSON.parse(r.stdout):null
}
function effective(){
  const {metadata,status}=get('pod')
  assert.equal(metadata.labels['opensandbox.io/session'],sid)
  const c=status.containerStatuses.find(x=>x.name==='runtime')
  assert.ok(metadata.uid&&c.containerID&&c.state.running)
  assert.equal(c.restartCount,0)
  const current=[metadata.uid,c.containerID]
  identity??=current
  assert.ok(identity.every((id,i)=>id===current[i]),'执行 Pod 或容器已替换')
  const {cpu,memory}=c.resources.limits
  const cpuCount=cpu.endsWith('m')?Number(cpu.slice(0,-1))/1000:Number(cpu)
  const [,n,unit]=memory.match(/^([0-9.]+)(Ki|Mi|Gi)?$/)
  const memoryMB=Number(n)*({Ki:1/1024,Mi:1,Gi:1024}[unit]??1/1048576)
  assert.ok(cpuCount>=min.cpuCount&&cpuCount<=max.cpuCount)
  assert.ok(memoryMB>=min.memoryMB&&memoryMB<=max.memoryMB)
  return {cpuCount,memoryMB}
}
async function quota(active){
  const q=await user.quota()
  const delta=Object.fromEntries(['sessions','active','cpuCount','memoryMB','diskSizeMB'].map(k=>[k,q[k]-before.usage[k]]))
  assert.deepEqual(delta,{sessions:active,active,cpuCount:active,memoryMB:768*active,diskSizeMB:64*active})
  return delta
}

// 常驻进程保留随机标识，子进程退出后由内核释放压力内存，避免 GC 干扰降载。
const writer=`
const fs=require('node:fs'),{spawn}=require('node:child_process')
const id=require('node:crypto').randomUUID()
let tick=0, child
setInterval(()=>{
  const target=Number(fs.readFileSync('pressure','utf8'))
  if(target&&!child){
    child=spawn(process.execPath,['load.cjs'])
    child.on('exit',()=>{if(!child.killed)process.exit(1);child=null})
  }else if(!target&&child)child.kill()
  fs.writeFileSync('beat.tmp',JSON.stringify({id,tick:++tick,busy:!!child}))
  fs.renameSync('beat.tmp','beat')
},500)`
const load=`
const fs=require('node:fs'), blocks=[]
for(;;){
  const target=Number(fs.readFileSync('pressure','utf8'))
  while(blocks.length<target)blocks.push(Buffer.alloc(1048576,1))
  const end=Date.now()+200
  while(Date.now()<end){}
}`
async function checkpoint(busy){
  const beat=await until(async()=>{
    if(!await box.files.exists('/home/user/beat'))return false
    const b=JSON.parse(await read('beat'))
    return b.busy===busy&&b.tick>(lastBeat?.tick??0)&&b
  },'后台进程心跳',30)
  assert.ok(!lastBeat||beat.id===lastBeat.id,'后台进程已替换')
  lastBeat=beat
  assert.ok(await read('marker')===marker,'文件内容改变')
  await quota(1)
  return beat.tick
}
async function observed(matches){
  return until(async()=>{
    const {cpuCount,memoryMB,autoscaling}=await user.api('/sandboxes/'+sid)
    assert.deepEqual(autoscaling,{min,max})
    return matches({cpuCount,memoryMB})&&{cpuCount,memoryMB}
  },'管控面回读已生效规格',45)
}
async function observe(phase,accept){
  return until(async()=>{
    const shape=effective()
    const sample={phase,seconds:Math.round((performance.now()-start)/1000),...shape}
    report.samples.push(sample)
    if(accept(shape))return shape
    if(phase==='load')await write('pressure',String(Math.min(480,Math.floor(shape.memoryMB)-128)))
    await sleep(10000)
  },phase,300)
}
try{
  assert.deepEqual(team(before).overrides,{})
  await limit(max)
  for(const [metric,value] of [['cpuCount',1.25],['memoryMB',896]]){
    const denial=await create({...max,[metric]:value})
    if(denial.sandboxID)await user.remove(denial.sandboxID)
    assert.equal(denial.reason,'team_quota')
    assert.equal(denial.metric,metric)
    report.denials.push({metric,reason:denial.reason})
    await quota(0)
  }
  sid=(await create(max)).sandboxID
  assert.deepEqual(effective(),min)
  report.reserved=await quota(1)
  box=await Sandbox.connect(sid,{...user.opts,timeoutMs:1800000})
  await write('marker',marker)
  await write('pressure','0')
  await write('writer.cjs',writer)
  await write('load.cjs',load)
  const job=await box.commands.run('exec node writer.cjs',{background:true,timeoutMs:0})
  await job.disconnect()
  report.lowTick=await checkpoint(false)
  const vpa=await until(()=>get('vpa'),'VPA 创建',60)
  assert.equal(vpa.spec.updatePolicy.updateMode,'InPlace')
  report.low=await observe('low',()=>true)
  await write('pressure','128')
  await checkpoint(true)
  report.high=await observe('load',s=>s.cpuCount>report.low.cpuCount&&s.memoryMB>=report.low.memoryMB+1)
  await write('pressure',String(Math.min(480,Math.floor(report.high.memoryMB)-128)))
  await sleep(15000)
  report.highTick=await checkpoint(true)
  report.high=effective()
  assert.ok(report.high.cpuCount>report.low.cpuCount&&report.high.memoryMB>report.low.memoryMB)
  report.observedHigh=await observed(s=>s.cpuCount>min.cpuCount&&s.memoryMB>min.memoryMB)
  await write('pressure','0')
  await checkpoint(false)
  report.released=await observe('release',s=>s.cpuCount<report.high.cpuCount&&s.memoryMB<report.high.memoryMB)
  report.observedLow=await observed(s=>s.cpuCount<report.observedHigh.cpuCount&&s.memoryMB<report.observedHigh.memoryMB)
  report.changes=(await user.ui('events?q='+sid)).filter(e=>e.sid===sid&&e.action==='vpa_applied').length
  assert.ok(report.changes>=2)
  report.finalTick=await checkpoint(false)
  report.continuity={samePod:true,sameContainer:true,restartCount:0,sameProcess:true,fileIntact:true}
  completed=true
}finally{
  try{
    try{
      if(sid)await user.remove(sid)
    }finally{
      await limit({cpuCount:null,memoryMB:null})
    }
    if(sid)await until(()=>!get('pod')&&!get('vpa')&&!get('job'),'Pod、Job 和 VPA 回收',90)
    report.after=await quota(0)
    assert.deepEqual(team(await user.ui('quota')).overrides,team(before).overrides)
    report.passed=completed
  }finally{
    save('ack-vpa',report)
  }
}
console.log('ACK VPA',report.low,report.high,report.released,report.continuity)
