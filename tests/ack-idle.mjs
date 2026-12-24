// 双 API 黑盒。只通过业务端点观测，不读取宿主目录、运行时状态、数据库或集群凭据。
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { get } from 'node:https'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { assert, client, request, root, save, sleep, testReplica, timed, until } from './runtime.mjs'

const env=process.env, cloud=env.OPENSANDBOX_EXECUTOR==='kubernetes'
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
const replica=await testReplica()
const user=await client(), other=await client('other')
const mcp=new Client({name:'idle-check',version:'1.0'})
const maxMs=cloud?230000:45000, short=cloud?5:3, long=cloud?17:9
const base='idle-'+randomUUID()+'.test'
const report={executor:cloud?'kubernetes':'local',short,long}
const usage=async()=>{
  const q=await user.quota()
  return Object.fromEntries(['sessions','active','cpuCount','memoryMB','diskSizeMB'].map(k=>[k,q[k]]))
}
const before=await usage()
const denied=(p,...codes)=>assert.rejects(p,e=>codes.includes(e.status))
let sid,domain,key,ca,snapshot
const path=()=>'/sandboxes/'+sid
const info=()=>user.api(path())
const inspect=()=>user.ui('sandboxes/'+sid)
const update=patch=>user.api(path(),patch,'PATCH')
const events=()=>user.ui('events?q='+sid)
const count=(list,name)=>list.filter(e=>e.sid===sid&&e.action===name).length
async function waitFor(name){
  return until(async()=>count(await events(),name)>0,'等待事件 '+name,maxMs/1000)
}
async function tool(name,args={},error){
  const result=await mcp.callTool({name,arguments:{sandboxID:sid,...args}},undefined,{timeout:maxMs})
  const value=result.structuredContent
  assert.equal(result.isError,!!error,name+' '+(value?.error?.reason||''))
  if(error)assert.equal(value.error.reason,error)
  return value
}
async function certificate(){
  const dir=mkdtempSync(join(tmpdir(),'idle-cert-'))
  try{
    const openssl=(...args)=>execFileSync('openssl',args,{cwd:dir,stdio:'ignore'})
    openssl('req','-x509','-newkey','rsa:2048','-nodes','-subj','/CN=idle-ca','-days','1','-keyout','ca.key','-out','ca.pem')
    openssl('req','-newkey','rsa:2048','-nodes','-subj','/CN=*.'+base,'-addext','subjectAltName=DNS:*.'+base,'-keyout','tls.key','-out','tls.req')
    openssl('x509','-req','-in','tls.req','-days','1','-copy_extensions','copy','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-out','tls.pem')
    const read=file=>readFileSync(join(dir,file),'utf8')
    ca=read('ca.pem')
    return await user.ui('domains',{name:'*.'+base,tls:'1.3',certificate:read('tls.pem'),privateKey:read('tls.key')})
  }finally{rmSync(dir,{recursive:true,force:true})}
}
function visit(token,port=8000){
  const servername=port+'-'+sid+'.'+base
  return new Promise((resolve,reject)=>{
    const req=get({hostname:'127.0.0.1',port:env.OPENSANDBOX_TLS_PORT,servername,ca,agent:false,
      headers:{host:servername+':'+env.OPENSANDBOX_TLS_PORT,'e2b-traffic-access-token':token},
      signal:AbortSignal.timeout(maxMs)},res=>{
      let text=''
      res.on('data',chunk=>text+=chunk)
      res.on('error',reject)
      res.on('end',()=>resolve({status:res.statusCode,text}))
    })
    req.on('error',reject)
  })
}
// Connect 的命令预算包含排队和唤醒。用原生帧读取服务端的超时结果，避免客户端先行断开。
async function deadline(token){
  const data=Buffer.from(JSON.stringify({process:{cmd:'/bin/bash',args:['-c','touch expired-command']}}))
  const head=Buffer.alloc(5)
  head.writeUInt32BE(data.length,1)
  const res=await fetch(replica+'/process.Process/Start',{method:'POST',redirect:'error',signal:AbortSignal.timeout(maxMs),
    headers:{'e2b-sandbox-id':sid,'x-access-token':token,'content-type':'application/connect+json',
      'connect-protocol-version':'1','connect-timeout-ms':'1'},body:Buffer.concat([head,data])})
  assert.equal(res.status,504)
  assert.equal((await res.json()).code,'deadline_exceeded')
}
async function unchanged(state){
  const current=await info()
  for(const k of ['generation','last','deadline','calls','revision','state','sleepMode'])assert.equal(current[k],state[k],k)
}

try{
  await mcp.connect(new StreamableHTTPClientTransport(new URL(replica+'/mcp'),{
    requestInit:{headers:{authorization:'Bearer '+user.opts.apiKey}}
  }))
  const createTool=(await mcp.listTools()).tools.find(t=>t.name==='sandbox_create')
  assert.equal(createTool.inputSchema.properties.lightSleepAfterSeconds.minimum,0)
  for(const invalid of [-1,1.5,4,5])await denied(user.api('/sandboxes',{idleSeconds:4,lightSleepAfterSeconds:invalid}),400)
  domain=await certificate()
  const created=await user.api('/sandboxes',{templateID:'web',timeout:600,autoPause:false,
    idleSeconds:4,lightSleepAfterSeconds:1,pausedRetentionSeconds:120,renewOnActivitySeconds:60})
  sid=created.sandboxID
  const old=await Sandbox.connect(sid,{...user.opts,timeoutMs:600000})
  const owner=await user.api(path()+'/connect',{timeout:600})
  const gen=owner.generation
  const resource=await usage()
  assert.equal(owner.lightSleepAfterSeconds,1)
  assert.equal(owner.lifecycle.lightSleepAt,null)
  await denied(update({idleSeconds:1}),400)
  await denied(update({lightSleepAfterSeconds:4}),400)
  await denied(other.api(path()+'/connect',{}),404)
  key=await user.ui('keys',{description:'闲置只限运行时',policy:{actions:['execute','preview'],sandboxID:sid,previewPorts:[8000]}})
  const restricted=await request(path()+'/connect',{'x-api-key':key.secret},{})
  const link=await request(path()+'/ports/8000/links',user.login,{})
  await until(async()=>{try{return (await visit(owner.trafficAccessToken)).status===200}catch{return false}},'测试证书生效')
  await old.files.write('/home/user/writer.cjs',[
    'const fs=require("fs"),fd=fs.openSync("ticks","wx")',
    'setInterval(()=>{',
    ' if(fs.existsSync("end")){fs.closeSync(fd);process.exit(0)}',
    ' fs.writeSync(fd,process.pid+" "+Date.now()+"\\n")',
    '},80)'
  ].join('\n'))
  const writer=await old.commands.run('exec node writer.cjs',{background:true,timeoutMs:0})
  await writer.disconnect()
  const activity=()=>user.api(path()+'/activity')
  await until(async()=> (await activity()).jobs.some(j=>j.pid===writer.pid),'静默后台写者已登记')
  await update({autoPause:true})
  await sleep(5200)
  assert.ok((await activity()).busy)
  assert.equal(count(await events(),'light_sleep'),0)
  const waiting=await tool('command_wait',{pid:writer.pid,waitSeconds:0})
  assert.equal(waiting.waitTimedOut,true)
  assert.equal(waiting.running,true)
  await update({idleSeconds:120,lightSleepAfterSeconds:60})
  await user.api(path()+'/pause',{mode:'light'})
  const frozen=await inspect()
  assert.equal(frozen.generation,gen)
  assert.equal(frozen.sleepMode,'light')
  assert.equal(frozen.snapshotBytes,0)
  assert.deepEqual(await usage(),resource)
  const freezeAt=Date.now()
  await sleep(1400)
  const held=await inspect()
  const frozenMs=Date.now()-freezeAt
  const cpuUsec=held.actual.cpuUsec-frozen.actual.cpuUsec
  assert.ok(cpuUsec>=0&&cpuUsec<frozenMs*250,'浅停期间 CPU 消耗过高')
  assert.ok(held.actual.memoryBytes>0)
  await unchanged(frozen)
  const awake=await user.api(path()+'/resume',{})
  assert.equal(awake.generation,gen)
  await sleep(450)
  await old.files.write('/home/user/end','1')
  await until(async()=>!(await activity()).busy,'静默任务正常退出')
  const ticks=(await old.files.read('/home/user/ticks')).trim().split('\n').map(line=>line.split(' ').map(Number))
  assert.ok(ticks.length>5&&ticks.every(([pid])=>pid===ticks[0][0]))
  const gap=Math.max(...ticks.slice(1).map(([,ts],i)=>ts-ticks[i][1]))
  assert.ok(gap>=1300,'冻结中的写者不应继续写文件')
  assert.ok(ticks.at(-1)[1]-ticks.at(-2)[1]<1300,'解冻后必须继续写入')
  Object.assign(report,{manualFreezeMs:frozenMs,cpuUsec,maxWriterGapMs:gap,writerRows:ticks.length,manualGeneration:gen})
  console.log('PASS 静默任务覆盖两级阈值，等待超时不取消写者，手动浅停停止写入，同代继续')

  assert.equal((await old.runCode('let marker=41;marker',{language:'javascript'})).text,'41')
  const configured=await update({idleSeconds:long,lightSleepAfterSeconds:short})
  assert.ok(configured.lifecycle.lightSleepAt&&configured.lifecycle.idleAt)
  await until(async()=>count(await events(),'light_sleep')===2,'自动浅停',long)
  const quick=await old.commands.run('printf warm',{timeoutMs:maxMs,requestTimeoutMs:maxMs})
  assert.equal(quick.stdout,'warm')
  const initial=await info()
  assert.ok(!initial.sleepMode&&initial.generation===gen&&initial.last>configured.last)
  assert.equal(count(await events(),'light_wake'),2)
  await until(async()=>count(await events(),'light_sleep')===3,'业务访问后重新进入浅停',long)
  const light=await info()
  assert.equal(light.sleepMode,'light')
  assert.equal(light.last,initial.last)
  assert.equal(light.generation,gen)
  assert.equal((await tool('sandbox_status')).sleepMode,'light')
  await denied(request('/shared-preview',{'x-opensandbox-share':link.token}),404)
  await denied(user.api(path()+'/commands'),409)
  await denied(request('/execute',{'x-access-token':restricted.envdAccessToken,'e2b-sandbox-id':sid},{language:'javascript',code:'1'}),409)
  await unchanged(light)
  await user.api(path()+'/timeout',{timeout:700})
  const renewed=await info()
  assert.ok(renewed.deadline>light.deadline)
  assert.equal(renewed.last,initial.last)
  assert.equal(renewed.lifecycle.idleAt,initial.lifecycle.idleAt)
  assert.equal(renewed.sleepMode,'light')
  // 从续租到深停只读事件日志，确认对账轮询不会重新起算深停时间。
  await waitFor('idle')
  const paused=await inspect()
  assert.equal(paused.state,'paused')
  assert.equal(paused.pauseMode,'full')
  assert.equal(paused.populated,false)
  assert.ok(!paused.actual&&paused.snapshotBytes>0)
  assert.equal(paused.last,initial.last)
  assert.equal(paused.generation,gen)
  const released=await usage()
  assert.deepEqual(released,{...resource,active:before.active,cpuCount:before.cpuCount,memoryMB:before.memoryMB})
  assert.equal((await visit('invalid')).status,404)
  assert.equal((await visit(owner.trafficAccessToken,8001)).status,403)
  assert.equal((await visit(restricted.trafficAccessToken)).status,409)
  await denied(other.api(path()+'/resume',{}),404)
  await denied(request(path()+'/connect',{'x-api-key':key.secret},{}),409)
  await tool('command_run',{argv:[]},'invalid')
  await deadline(owner.envdAccessToken)
  await sleep(480)
  await unchanged(paused)
  assert.equal((await info()).computeSeconds,paused.computeSeconds)
  Object.assign(report,{resource,released,snapshotBytes:paused.snapshotBytes,observedIdleSeconds:paused.changed-initial.last})
  console.log('PASS 自动浅停与深停共用空闲起点，轮询、续租、越权请求和过期命令不唤醒，计算归零并保留工作盘')

  // 命令没有重放键。只发起一次，逐条核对写入。三个入口必须共享本次恢复。
  const [[sdk,run,page],wakeMs]=await timed(()=>Promise.all([
    old.commands.run("echo sdk >> calls; printf sdk",{timeoutMs:maxMs,requestTimeoutMs:maxMs}),
    tool('command_run',{command:"echo mcp >> calls; printf mcp",seconds:Math.floor(maxMs/1000)}),
    visit(owner.trafficAccessToken)
  ]))
  assert.equal(sdk.stdout,'sdk')
  assert.equal(run.stdout,'mcp')
  assert.equal(page.status,200)
  assert.match(page.text,/OpenSandbox/)
  const live=await update({lightSleepAfterSeconds:0,idleSeconds:120})
  assert.equal(live.generation,gen+1)
  assert.equal(live.lightSleepAfterSeconds,0)
  assert.equal(live.pausedRetentionSeconds,120)
  assert.equal(live.lifecycle.renewOnActivitySeconds,60)
  assert.deepEqual(await usage(),resource)
  assert.deepEqual((await old.files.read('/home/user/calls')).trim().split('\n').sort(),['mcp','sdk'])
  assert.equal(await old.files.exists('/home/user/expired-command'),false)
  assert.equal((await old.runCode('++marker',{language:'javascript'})).text,'42')
  const history=await events()
  assert.equal(count(history,'wake'),1)
  assert.equal(count(history,'idle'),1)
  assert.equal(count(history,'light_wake'),2)
  Object.assign(report,{wakeMs,wakes:count(history,'wake'),lightWakes:count(history,'light_wake'),restoredGeneration:live.generation,observedCommands:2})
  // 分支点只保存工作盘，使用继承的短阈值校验新策略。只改长阈值不能间接跳过浅停。
  await update({lightSleepAfterSeconds:short})
  snapshot=await user.api(path()+'/snapshots',{mode:'filesystem'})
  await denied(user.api('/sandboxes',{templateID:snapshot.id,idleSeconds:short}),400)
  await user.remove(sid)
  sid=undefined
  console.log('PASS 原 SDK、另一 API 上的 MCP 和 HTTPS 端口并发首访，仅一次恢复和一份预留，命令各执行一次')

  // 显式清除继承的短阈值后直接深停，暂停保留期独立到期，迟到请求不得复活。
  const expiring=await user.api('/sandboxes',{templateID:snapshot.id,idleSeconds:2,lightSleepAfterSeconds:0,pausedRetentionSeconds:3,timeout:600})
  sid=expiring.sandboxID
  assert.equal(expiring.lightSleepAfterSeconds,0)
  assert.equal(expiring.sourceSnapshot,snapshot.id)
  assert.equal(expiring.lifecycle.renewOnActivitySeconds,60)
  await user.api('/snapshots/'+snapshot.id,undefined,'DELETE')
  snapshot=undefined
  await waitFor('idle')
  const receipt=await until(async()=>{
    const list=(await user.ui('governance?sid='+sid)).receipts
    return list.length===1&&list[0].completedAt&&list[0]
  },'保留期到期删除并发布回执',maxMs/1000)
  assert.equal(receipt.cause,'expired')
  await denied(user.api(path()+'/connect',{}),404)
  await denied(request('/execute',{'e2b-sandbox-id':sid,'x-access-token':expiring.envdAccessToken},{language:'javascript',code:'1'}),404)
  const final=await events()
  assert.equal(count(final,'expired'),1)
  assert.equal(count(final,'light_sleep'),0)
  assert.equal(count(final,'wake'),0)
  report.after=await usage()
  assert.deepEqual(report.after,before)
  report.expiry=receipt.cause
  save('ack-idle',report)
  console.log('PASS 快照继承策略，清除短阈值后直接深停，保留期到期只删除一次，迟到请求不能复活，资源归还')
}finally{
  await mcp.close()
  if(sid)await user.remove(sid)
  if(snapshot)await user.api('/snapshots/'+snapshot.id,undefined,'DELETE')
  if(key)await user.ui('keys/'+key.id,undefined,'DELETE')
  if(domain)await user.ui('domains/'+domain.id,undefined,'DELETE')
  await Promise.all([user.logout(),other.logout()])
}
