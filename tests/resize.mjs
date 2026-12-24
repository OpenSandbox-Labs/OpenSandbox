// 真实进程、独立卷与双 API。控制面结果另与 cgroup、宿主挂载容量和写入内容交叉核对。
import { createHash, randomBytes } from 'node:crypto'
import { existsSync, readFileSync, readlinkSync, statfsSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { assert, client, request, root, save, testReplica, until } from './runtime.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
const privateDir=env.OPENSANDBOX_ISOLATION_DIR
const nodeDir=env.OPENSANDBOX_STATE+'/runs/'+env.OPENSANDBOX_NAMESPACE+'/worker/'+(env.OPENSANDBOX_NODE||'node-local')
const otherApi=await testReplica()
const [owner,other,admin]=await Promise.all([client(),client('other'),client('admin')])
const token=randomBytes(6).toString('hex')
const initial=await owner.quota()
const MiB=1024*1024
const volume=await owner.ui('volumes',{name:'resize-'+token,sizeMB:32})
const mount='/mnt/files'
const volpath=nodeDir+'/volumes/'+volume.id+'/disk'
const resizeVolume=sizeMB=>owner.ui('volumes/'+volume.id,{sizeMB},'PATCH')
async function create(user,body){
  const r=await request('/sandboxes',user.login,{timeout:600,idleSeconds:300,...body},'POST',[503])
  if(!r.sandboxID) throw new Error(r.reason+' '+r.message)
  return r
}
const sandbox=await create(owner,{cpuCount:1,memoryMB:512,diskSizeMB:64,envVars:{OWNER:token},
  volumeMounts:[{name:volume.id,path:mount}]})
const sid=sandbox.sandboxID
assert.match(sid,/^rl-[a-z0-9]+$/)
const dir=nodeDir+'/'+sid+'/work'
const cg='/sys/fs/cgroup/'+sid
const path='/sandboxes/'+sid
const inspect=(who=owner)=>who.ui('sandboxes/'+sid)
const change=body=>request(path+'/resources',owner.login,body,'PATCH')
const shape=({cpuCount,memoryMB,diskSizeMB})=>({cpuCount,memoryMB,diskSizeMB})
const text=file=>readFileSync(file,'utf8')
const sha=v=>createHash('sha256').update(v).digest('hex')
const disk=file=>{const s=statfsSync(file);return s.bsize*s.blocks/MiB}
const report={rounds:[]}
async function shell(who,id,code){
  const r=await who.ui('sandboxes/'+id+'/tool',{type:'shell',code})
  assert.equal(r.exitCode,0)
  return Buffer.from(r.stdout,'base64').toString().trim()
}
const exec=code=>shell(owner,sid,code)
async function refuse(promise,status){
  await assert.rejects(promise,e=>e.status===status)
}
async function verify(expected){
  const s=await inspect()
  assert.equal(s.state,'running')
  assert.deepEqual(shape(s),expected)
  assert.deepEqual(s.desired,expected)
  assert.deepEqual(shape(s.actual),expected)
  assert.equal(+text(cg+'/memory.max'),expected.memoryMB*MiB)
  const [quota,period]=text(cg+'/cpu.max').split(' ').map(Number)
  assert.equal(quota/period,expected.cpuCount)
  assert.equal(disk(dir),expected.diskSizeMB)
  const usage=await owner.quota()
  for(const k of Object.keys(expected)) assert.equal(usage[k]-initial[k],expected[k])
  assert.equal(usage.sessions-initial.sessions,1)
  assert.equal(usage.active-initial.active,1)
  return s
}
const log=()=>text(dir+'/sequence')
async function advance(previous){
  const data=await until(()=>existsSync(dir+'/sequence')&&log().length>previous.length+40&&log(),'工作盘写入继续')
  assert.ok(data.startsWith(previous))
  await until(()=>text(volpath+'/sequence').startsWith(data),'独立卷同步写入')
  return data
}
async function adjust(patch){
  const old=await inspect(), previous=log()
  const target={...shape(old),...patch}
  const r=await change({...patch,expected:shape(old)})
  assert.equal(r.lastResize.outcome,'applied')
  assert.deepEqual(r.lastResize.target,target)
  assert.ok(r.lastResize.durationMs>=r.lastResize.pauseWindowMs && r.lastResize.pauseWindowMs>0)
  report.rounds.push({target,durationMs:r.lastResize.durationMs,pauseWindowMs:r.lastResize.pauseWindowMs})
  await verify(target)
  await advance(previous)
}

// 仅专属 Worker 能临时隐藏本地 runsc。其他运行模式不接触任何运行时文件。
async function isolatedRuntime(){
  assert.match(privateDir,/^\/tmp\/opensandbox-iso\.[0-9A-Za-z]{8}$/)
  assert.equal(env.OPENSANDBOX_STATE,privateDir+'/state')
  assert.equal(existsSync('/dev/kvm'),false)
  const link=privateDir+'/.cache/runsc',real=resolve('.cache/runsc')
  assert.equal(readlinkSync(link),real)
  const commands=text(cg+'/cgroup.procs').trim().split('\n').map(pid=>text('/proc/'+pid+'/cmdline'))
  assert.ok(commands.some(c=>c.includes('--platform=systrap')),'运行时参数未确认')
  const actual=(await inspect()).actual
  assert.equal(actual.pidsLimit,+text(cg+'/pids.max'))
  assert.equal(actual.pidsLimit,192)
  assert.equal(actual.memoryMB,512)
  assert.equal(await exec('id -u; ulimit -u'),'1000\n64')
  const previous=log()
  unlinkSync(link)
  try{
    const failure=await request('/sandboxes',owner.login,{metadata:{name:'must-reject'}},'POST',[503])
    assert.equal(failure.reason,'runtime_unavailable')
    await advance(previous)
  }finally{symlinkSync(real,link)}
  await until(async()=> (await admin.ui('pools')).flatMap(p=>p.nodes).some(n=>n.health.runtimeAvailable),'运行时恢复')
  assert.equal((await owner.quota()).active,initial.active+1)
  assert.equal((await owner.quota()).sessions,initial.sessions+1)
  assert.equal(await exec('cat same'),token)
  report.isolation={kvm:false,platform:'systrap',uid:1000,pidsLimit:actual.pidsLimit,guestProcessLimit:64,memoryMB:actual.memoryMB}
  console.log('PASS 无 KVM · systrap · UID 1000 · 内存 512 MiB · 进程限制 64 / cgroup 192 · 缺 runsc 拒绝新建，原任务持续写入')

  // 仅让本次实例的首个 resume 失败。此时内核限制已生效，必须由节点对账恢复原值并解冻。
  const hook=privateDir+'/fail-resume'
  writeFileSync(hook,`#!/bin/sh
case " $* " in
  *" resume ${sid} "*) if [ ! -e "${privateDir}/injected" ] && mkdir "${privateDir}/injected"; then exit 1; fi ;;
esac
exec "${real}" "$@"
`,{mode:0o700})
  const before=shape(await inspect()), usage=await owner.quota(), proof=log()
  unlinkSync(link)
  symlinkSync(hook,link)
  try{
    await refuse(change({cpuCount:1.5,diskSizeMB:96}),503)
    assert.ok(existsSync(privateDir+'/injected'))
  }finally{unlinkSync(link);symlinkSync(real,link)}
  await until(async()=> (await inspect()).state==='running','中途失败后回滚')
  const current=await verify(before)
  assert.equal(current.lastResize.outcome,'rolled_back')
  assert.match(current.lastResize.reason,/resume/)
  assert.equal((await owner.quota()).coresPerMinute,usage.coresPerMinute)
  await advance(proof)
  console.log('PASS 已改内核限制时中断恢复指令，旧规格回读、退还 CPU 增量，原进程继续')
}

try{
  const sibling=await create(other,{envVars:{OWNER:'sibling'}})
  try{
    const same='printf %s "$OWNER" > same; cat same'
    assert.equal(await exec(same),token)
    assert.equal(await shell(other,sibling.sandboxID,same),'sibling')
    assert.equal(await exec('cat same'),token)
    await refuse(request(path,other.login),404)
    await refuse(request(path+'/resources',other.login,{cpuCount:.5},'PATCH'),404)
  }finally{await request('/sandboxes/'+sibling.sandboxID,other.login,undefined,'DELETE')}
  // 持有两个打开的描述符、一段内存和子进程。行号、进程身份与之前文件偏移写在每一行。
  const writer=`
    const fs=require("fs")
    const child=require("child_process").spawn("/bin/sleep",["360"],{stdio:"ignore"})
    const files=["sequence","/mnt/files/sequence"].map(p=>fs.openSync(p,"w+"))
    const kept=Buffer.alloc(110*1024*1024,7)
    let n=0,offset=0
    const timer=setInterval(()=>{
      process.kill(child.pid,0)
      if(fs.existsSync("stop")){
        clearInterval(timer);files.forEach(fd=>fs.closeSync(fd));child.kill()
        fs.writeFileSync("done",JSON.stringify({n,offset}));return
      }
      const line=[++n,process.pid,child.pid,process.env.OWNER,kept[n%kept.length],offset,Date.now()].join(":")+"\\n"
      files.forEach(fd=>fs.writeSync(fd,line))
      offset+=line.length
    },40)
  `
  const code=`dd if=/dev/zero of=large bs=1M count=17 && cp large /mnt/files/large && exec node -e '${writer}'`
  await owner.ui('sandboxes/'+sid+'/tool',{type:'background',code})
  await advance('')
  const start=await verify(shape(sandbox))
  const operational=await inspect(admin)
  assert.deepEqual(operational.hourlyRates,start.hourlyRates)
  assert.equal(start.hourlyRates.currency,'CNY')
  assert.ok(start.minimum.memoryMB>128 && start.minimum.diskSizeMB>=18)
  assert.ok(!operational.envNames && !operational.volumeMounts)
  if(privateDir)await isolatedRuntime()
  for(const patch of [{cpuCount:1.5},{memoryMB:768},{diskSizeMB:96},{cpuCount:1},{memoryMB:512},{diskSizeMB:64}]) await adjust(patch)
  for(const size of [64,32]){
    assert.equal((await resizeVolume(size)).sizeMB,size)
    assert.equal(disk(volpath),size)
    await advance(log())
  }
  await refuse(resizeVolume(16),409)
  assert.equal(disk(volpath),32)
  const vol=await owner.ui('volumes/'+volume.id)
  assert.equal(vol.actualMB,32)
  assert.ok(vol.minimumMB>=18 && vol.hourlyPerGiB>0)
  assert.match(vol.lastResize.reason,/保留原容量/)
  await refuse(other.ui('volumes/'+volume.id),404)
  await refuse(owner.ui('volumes/'+volume.id,{sizeMB:40,expectedSizeMB:64},'PATCH'),409)
  assert.equal(disk(volpath),32)
  const baseline=await owner.quota()
  for(const [body,status,reason] of [[{cpuCount:1.5,diskSizeMB:16},409,/工作盘/],[{memoryMB:128},409,/内存/],[{cpuCount:16},429,/配额/]]){
    const prior=log()
    await refuse(change(body),status)
    const unchanged=await verify(shape(start))
    assert.match(unchanged.lastResize.reason,reason)
    assert.equal((await owner.quota()).coresPerMinute,baseline.coresPerMinute)
    await advance(prior)
  }
  console.log('PASS CPU、内存、工作盘和独立卷分别扩缩，拒绝危险缩容与越额，回滚后写入连续')
  const compete=async(base,cpuCount)=>fetch(base+path+'/resources',{method:'PATCH',
    headers:{...owner.login,'content-type':'application/json'},body:JSON.stringify({cpuCount,expected:shape(start)}),
    signal:AbortSignal.timeout(15000),redirect:'error'})
  const results=await Promise.all([compete(root,1.25),compete(otherApi,1.5)])
  assert.deepEqual(results.map(r=>r.status).sort(),[200,409])
  const winner=await results.find(r=>r.ok).json()
  await verify(shape(winner))
  const expectedCores=baseline.coresPerMinute+winner.cpuCount-1
  assert.equal((await owner.quota()).coresPerMinute,expectedCores)
  const beforePause=log()
  await request(path+'/pause',owner.login,{})
  const paused=await inspect()
  assert.ok(!paused.actual&&paused.captured.memoryBytes>0)
  await until(async()=> (await owner.ui('volumes/'+volume.id)).actualMB===null,'暂停后卷落盘')
  assert.ok((await owner.ui('volumes/'+volume.id)).minimumMB>=18)
  await refuse(resizeVolume(16),409)
  await refuse(change({diskSizeMB:16}),409)
  const changed=await change({cpuCount:.75,memoryMB:640,diskSizeMB:80})
  assert.equal(changed.lastResize.outcome,'deferred')
  assert.equal((await owner.quota()).active,initial.active)
  assert.equal((await owner.quota()).coresPerMinute,expectedCores)
  await request(path+'/resume',owner.login,{})
  await verify(shape(changed))
  await advance(beforePause)
  const ops=await inspect(admin)
  await admin.ui('sandboxes/'+sid+'/actions',{action:'resize',reason:'改配演练',revision:ops.revision,cpuCount:1})
  const final=await verify({...shape(changed),cpuCount:1})
  assert.deepEqual((await inspect(admin)).lastResize,final.lastResize)
  await advance(log())
  await exec('touch stop')
  const end=await until(()=>existsSync(dir+'/done')&&JSON.parse(text(dir+'/done')),'打开文件写入结束')
  const data=log(),rows=data.trim().split('\n')
  assert.equal(end.n,rows.length)
  assert.equal(end.offset,data.length)
  assert.equal(sha(data),sha(text(volpath+'/sequence')))
  const identity=rows[0].split(':').slice(1,3)
  let offset=0,last=0,maxGapMs=0
  rows.forEach((line,i)=>{
    const parts=line.split(':')
    assert.deepEqual(parts.slice(0,6),[String(i+1),...identity,token,'7',String(offset)])
    offset+=line.length+1
    const t=Number(parts[6]);if(last)maxGapMs=Math.max(maxGapMs,t-last);last=t
  })
  report.write={lines:rows.length,bytes:end.offset,sha256:sha(data),maxGapMs}
  save('resize',report)
  console.log(`PASS 跨副本竞争仅一笔生效，暂停改配、恢复和管理端调整前后 ${rows.length} 行无丢失或重复，文件偏移、环境、进程与两个盘内容一致`)
}finally{
  await request(path,owner.login,undefined,'DELETE',[404])
  await owner.ui('volumes/'+volume.id,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout(),admin.logout()])
}
