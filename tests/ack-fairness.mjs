// J12 仅使用 accept.sh 的一次性双 API 环境。只导出序号、计数和耗时，凭据、请求号与节点名留在内存中。
import { randomUUID } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { assert, client, root, save, testReplica, until } from './runtime.mjs'

const env=process.env
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
const api=[root,await testReplica()]
assert.notEqual(...api)
const [a,other,admin]=await Promise.all(['demo','other','admin'].map(client))
const mcp=new Client({name:'opensandbox-fairness',version:'1.0.0'})
const cluster=env.OPENSANDBOX_EXECUTOR==='kubernetes'
const shape={cpuCount:.5,memoryMB:256,diskSizeMB:64,timeout:900,idleSeconds:600}
const clock=()=>performance.now()
const began=clock(), ms=t=>Math.round((clock()-t)*10)/10
const results=[], probes=[], ledger=[], live=new Map()
const report={timeUTC:new Date().toISOString(),executor:cluster?'kubernetes':'local',apiReplicas:2,
  shape,results,probes,coverage:{fileConcurrency:'共享账号、Team 和实例并发，无独立上传下载组',
    scheduling:'验证预留和拒绝期间的实际业务进展，不证明 FIFO、权重或延迟保障',
    capacity:'仅调整隔离空间执行进程的活动数上限，不压满物理集群'}}
let b,primary,neighbor,foreign,sdk,template,stage='baseline'
const apiKey=u=>({'x-api-key':u.opts.apiKey})
const guest=box=>({'e2b-sandbox-id':box.sandboxID,'x-access-token':box.envdAccessToken})
const path=box=>'/sandboxes/'+box.sandboxID
const quota=()=>a.ui('quota')
const team=(q,id='demo')=>q.teams.find(t=>t.id===id)
const limit=(limits,id='demo')=>a.ui('teams/'+id+'/quota',{limits},'PATCH')
const fields=['sessions','active','cpuCount','memoryMB','diskSizeMB','concurrency','templates']
const usage=async u=>{
  const q=await u.quota()
  return Object.fromEntries(fields.map(k=>[k,q[k]]))
}
const idle=async n=>until(async()=>{
  const q=await quota()
  return q.usage.concurrency===0&&q.usage.active===n&&q
},'并发与活动名额归还',30)
function row(kind,entry,replica,level){
  const r={kind,entry,replica,level,seq:'j'+(results.length+1),atMs:ms(began)}
  results.push(r)
  return r
}
async function all(jobs){
  const done=await Promise.allSettled(jobs)
  const bad=done.find(x=>x.status==='rejected')
  if(bad)throw bad.reason
  return done.map(x=>x.value)
}
async function raw(i,url,headers,body,method=body===undefined?'GET':'POST'){
  return fetch(api[i]+url,{method,headers,body,redirect:'error',signal:AbortSignal.timeout(cluster?240000:60000)})
}
async function call(i,url,headers,body,method){
  const r=await raw(i,url,{'content-type':'application/json',...headers},JSON.stringify(body),method)
  const data=r.status===204?null:await r.json()
  return {status:r.status,data,rid:r.headers.get('x-request-id')}
}
function record(r,t,{status,data}){
  r.status=status
  r.totalMs=ms(t)
  if(status>=400)Object.assign(r,{reason:data.reason,metric:data.metric})
}
function denied(r,reason,metric,status=429){
  assert.deepEqual([r.status,r.reason,r.metric],[status,reason,metric],r.kind+' '+r.entry)
}
function keep(box,headers){
  if(box?.sandboxID)live.set(box.sandboxID,headers)
  return box
}
async function remove(id){
  const {status}=await call(1,'/sandboxes/'+id,live.get(id),undefined,'DELETE')
  assert.ok([204,404].includes(status))
  live.delete(id)
}
async function consoleCommand(r,code){
  const t=clock()
  const response=await call(r.replica,'/console'+path(primary)+'/tool',a.login,{type:'shell',code})
  record(r,t,response)
  if(r.status===200)assert.equal(response.data.exitCode,0)
  return response
}

// 解析 Connect 流。首个 start 带进程号，首个 stdout 才是邻居真正读到业务内容的时间。
async function processRun(r,box,code,timeout=90000,hold=false){
  const body=Buffer.from(JSON.stringify({process:{cmd:'/bin/bash',args:['-c',code]},stdin:hold}))
  const head=Buffer.alloc(5)
  head.writeUInt32BE(body.length,1)
  const t=clock()
  const res=await raw(r.replica,'/process.Process/Start',{...guest(box),
    'content-type':'application/connect+json','connect-timeout-ms':String(timeout)},Buffer.concat([head,body]))
  const rid=res.headers.get('x-request-id')
  r.status=res.status
  if(!res.ok){
    const data=await res.json()
    record(r,t,{status:res.status,data})
    // Connect 按协议只返回标准码。通过同一请求号核对服务端拒绝层级，不能把任意 429 算成实例已满。
    r.connectCode=data.code
    const {request}=await admin.ui('requests/'+rid)
    assert.equal(request.status,r.status)
    r.reason=request.reason
    assert.equal(r.connectCode,r.status===429?'resource_exhausted':'deadline_exceeded')
    return {rid}
  }
  let pending=Buffer.alloc(0),pid,stdout=''
  async function* events(){
    for await(const chunk of res.body){
      pending=Buffer.concat([pending,chunk])
      while(pending.length>=5){
        const size=5+pending.readUInt32BE(1)
        if(pending.length<size)break
        const msg=JSON.parse(pending.subarray(5,size))
        pending=pending.subarray(size)
        assert.ok(!msg.error)
        if(msg.event)yield msg.event
      }
    }
    assert.equal(pending.length,0)
  }
  const stream=events()
  async function consume(pause){
    while(true){
      const {done,value:e}=await stream.next()
      if(done)break
      if(e.start){pid=e.start.pid;r.firstFrameMs=ms(t)}
      if(e.data?.stdout){
        r.stdoutMs??=ms(t)
        stdout+=Buffer.from(e.data.stdout,'base64').toString()
        if(pause&&stdout===r.seq)return
      }
      if(e.end)r.exitCode=e.end.exitCode
    }
    r.totalMs=ms(t)
    assert.equal(stdout,r.seq)
    assert.ok(pid&&r.stdoutMs>=r.firstFrameMs&&r.totalMs>=r.stdoutMs)
    assert.equal(r.exitCode,r.cancelled?137:0)
  }
  await consume(hold)
  if(hold)assert.ok(pid&&r.exitCode===undefined)
  return {pid,rid,box,r,finish:()=>consume(false)}
}
async function probe(phase,level,onlyForeign=false){
  const clients=onlyForeign?[['other',foreign]]:[['B',neighbor],['other',foreign]]
  await all(clients.map(async([actor,box])=>{
    const seq='p'+(probes.length+1)
    const r={actor,seq,phase,level,replica:Math.floor(probes.length/2)%2,atMs:ms(began)}
    probes.push(r)
    await processRun(r,box,'echo '+seq+' >> neighbor && printf %s "$(tail -1 neighbor)"')
    assert.equal(r.status,200)
  }))
}
async function trace(rid,r){
  const {status,trace,outcome}=await until(async()=>{
    const {request}=await admin.ui('requests/'+rid)
    return request.outcome!=='streaming'&&request
  },'异步追踪终态',10)
  assert.equal(status,r.status)
  r.queueMs=trace.stages.queue
  r.outcome=outcome
  assert.ok(Number.isFinite(r.queueMs)&&r.queueMs>=0)
}

async function create(level,cancel=false){
  const batch=await all(Array.from({length:level},async(_,i)=>{
    const r=row('create','http',i,level),t=clock()
    const out=await call(i,'/v2/sandboxes',{...apiKey(a),'idempotency-key':randomUUID(),prefer:'respond-async'},
      {...shape,templateID:template.id,metadata:{fair:r.seq}})
    record(r,t,out)
    keep(out.data,apiKey(a))
    if(r.status===429){denied(r,'team_quota','createConcurrency');return}
    assert.equal(r.status,202)
    assert.equal(out.data.status,'pending')
    return {r,t,...out.data}
  }))
  const accepted=batch.filter(Boolean)
  assert.equal(accepted.length,1)
  const {r,t,sandboxID,operationID}=accepted[0]
  const op='/operations/'+operationID
  assert.equal(team(await quota()).usage.createConcurrency,1)
  if(level===2)await probe('createPending',level)
  if(cancel){
    const cancelAt=clock()
    const stop=await call(1-r.replica,op,apiKey(a),undefined,'DELETE')
    assert.equal(stop.status,202)
    r.cancelMs=ms(cancelAt)
  }
  const end=await until(async()=>{
    const operation=await a.api(op)
    return !['pending','cancelling'].includes(operation.status)&&operation
  },'异步创建终态',240)
  r.completionMs=ms(t)
  r.outcome=end.status
  assert.equal(end.status,cancel?'cancelled':'succeeded')
  if(cancel){
    assert.equal((await call(1,'/sandboxes/'+sandboxID,apiKey(a))).status,404)
    live.delete(sandboxID)
    return
  }
  const box=await a.api('/sandboxes/'+sandboxID)
  assert.equal(box.metadata.fair,r.seq)
  const starts=await a.ui('sandboxes/'+sandboxID+'/tool',{type:'shell',code:'cat starts'})
  assert.equal(Buffer.from(starts.stdout,'base64').toString(),'started\n')
  return box
}

async function lifecycle(){
  await limit({createConcurrency:1,restoreConcurrency:1})
  await limit({reservedActive:1},b)
  template=await a.ui('templates',{name:'fairness',base:'base',startCommand:'sleep 2; echo started >> starts',readyCommand:'test -s starts'})
  const one=await create(1)
  const attempt=async(reason,metric,who=a)=>{
    const r=row('capacity','http',1),t=clock()
    const res=await call(1,'/sandboxes',apiKey(who),shape)
    keep(res.data,apiKey(who))
    record(r,t,res)
    denied(r,reason,metric,reason==='capacity'?503:429)
  }
  await attempt('team_quota','reservedActive')
  const auth={...a.login,'x-opensandbox-team':b}
  const response=await call(1,'/sandboxes',auth,shape)
  assert.equal(response.status,201)
  neighbor=keep(response.data,auth)
  foreign=keep(await other.api('/sandboxes',shape),apiKey(other))
  await attempt('quota','active')
  await a.api(path(one)+'/pause',{})
  const two=await create(2)
  await a.api(path(two)+'/pause',{})
  await create(1,true)
  assert.equal((await idle(1)).usage.sessions,3)
  // 同一账号仍有 B 在运行。即使恢复特别快、第二次申请错过分项竞争，也不能越过活动数上限。
  for(const boxes of [[one],[one,two]]){
    const before=await a.ui('sandboxes')
    const winners=await all(boxes.map(async(box,i)=>{
      const r=row('resume','http',i,boxes.length),t=clock()
      const res=await call(i,path(box)+'/resume',apiKey(a),{})
      record(r,t,res)
      if(res.status===429){
        if(r.reason==='quota')denied(r,'quota','active')
        else denied(r,'team_quota','restoreConcurrency')
        return
      }
      assert.equal(r.status,200)
      return res.data
    }))
    assert.equal(winners.filter(Boolean).length,1)
    primary=winners.find(Boolean)
    assert.equal((await idle(2)).usage.sessions,3)
    const after=await a.ui('sandboxes')
    for(const box of boxes){
      const matches=s=>s.sandboxID===box.sandboxID
      const won=box.sandboxID===primary.sandboxID
      assert.equal(after.find(matches).generation,before.find(matches).generation+Number(won))
      assert.equal(after.find(matches).state,won?'running':'paused')
    }
    if(boxes.length===1)await a.api(path(primary)+'/pause',{})
    else await remove(boxes.find(box=>box.sandboxID!==primary.sandboxID).sandboxID)
  }
  const pool=(await admin.ui('pools')).find(p=>p.id==='pool-local')
  assert.equal(pool.nodes.length,1)
  const node=pool.nodes[0]
  const instances=await admin.ui('sandboxes')
  const boxes=[primary,neighbor,foreign]
  assert.ok(boxes.every(box=>instances.some(s=>s.sandboxID===box.sandboxID&&s.node===node.id)))
  report.placement={sameWorker:true,originalActive:node.limits.active,testActive:3}
  if(cluster){
    const current=await admin.ui('ack')
    const nodes=boxes.map(box=>current.pods.find(p=>p.sessionId===box.sandboxID&&p.ready&&!p.terminating)?.node)
    report.placement.samePhysicalNode=nodes.every(Boolean)?new Set(nodes).size===1:null
    // 用值班台返回的三个就绪 Pod 实际落点验收，不能以 Worker 或亲和性声明代替。
    assert.equal(report.placement.samePhysicalNode,true,'J12 需要两个租户的三个实例同机')
    report.placement.readyDedicatedNodes=current.nodes.filter(n=>n.dedicated&&n.ready&&!n.cordoned).length
  }
  // 仅调整一次性 schema 中的执行进程名额，不修改物理节点或集群配置。
  const adjust=(revision,active)=>admin.ui('nodes/'+node.id,{revision,limits:{active},reason:'并发限额验收'},'PATCH')
  const changed=await adjust(node.revision,3)
  try{
    const before=await usage(other)
    await attempt('capacity','active',other)
    assert.deepEqual(await usage(other),before)
  }finally{await adjust(changed.revision,node.limits.active)}
  console.log('PASS 创建和恢复阶梯、异步取消、Team 预留、账号与执行进程上限')
}

async function tool(name,args){
  const reply=await mcp.callTool({name,arguments:{sandboxID:primary.sandboxID,...args}})
  const result=reply.structuredContent
  assert.ok(result?.requestID)
  assert.equal(reply.isError,!!result.error)
  return result
}
async function runEntry(r,code){
  const t=clock()
  if(r.entry==='console')return consoleCommand(r,code)
  if(r.entry==='http')return processRun(r,primary,code)
  if(r.entry==='mcp'){
    const out=await tool('command_run',{command:code})
    // MCP 的工具错误嵌入 JSON-RPC 成功响应。status 记录业务码。
    r.transportStatus=200
    record(r,t,{status:out.error?.code||200,data:out.error})
    if(!out.error){assert.equal(out.exitCode,0);assert.equal(out.stdout,r.seq)}
    return
  }
  try{
    const result=await sdk.commands.run(code,{timeoutMs:15000})
    assert.equal(result.exitCode,0)
    assert.equal(result.stdout,r.seq)
    record(r,t,{status:200})
  }catch(error){
    // Connect 流 429 可能被包装成不可达且丢失请求号。本轮只允许 SDK 从副本 1 启动该实例的进程。
    r.sdkError=error.name
    r.totalMs=ms(t)
    if(r.kind!=='race')throw error
    const {instance}=await (await raw(1,'/readyz',{})).json()
    const starts=(await admin.ui('requests?q='+primary.sandboxID)).filter(x=>
      x.api===instance&&x.sid===primary.sandboxID&&x.route==='POST /process.Process/Start')
    assert.equal(starts.length,1)
    assert.equal(starts[0].status,429)
    r.status=starts[0].status
    r.reason=starts[0].reason
  }
}
async function race(){
  await limit({commandConcurrency:1})
  const entries=['sdk','mcp','console','http']
  const jobs=entries.map((name,i)=>row('race',name,[1,1,0,0][i],4))
  const done=Promise.allSettled(jobs.map(r=>runEntry(r,'echo '+r.seq+' >> ledger; sleep 2; printf '+r.seq)))
  let outcomes
  try{
    await until(async()=>team(await quota()).usage.commandConcurrency===1,'唯一命令名额',6)
    await probe('race',4)
  }finally{outcomes=await done}
  const bad=outcomes.find(x=>x.status==='rejected')
  if(bad)throw bad.reason
  assert.equal(jobs.filter(r=>r.status===200).length,1)
  for(const r of jobs){
    if(r.status===200)ledger.push(r.seq)
    else denied(r,'team_quota',['sdk','http'].includes(r.entry)?undefined:'commandConcurrency')
  }
  await idle(2)
  // 再逐个走同一条成功路径，排除某个入口不可用导致的假拒绝。
  for(const [i,name] of entries.entries()){
    const r=row('reuse',name,[1,1,0,0][i],1)
    await runEntry(r,'echo '+r.seq+' >> ledger; printf '+r.seq)
    assert.equal(r.status,200)
    ledger.push(r.seq)
  }
  await limit({commandConcurrency:null})
  console.log('PASS 官方 SDK、MCP、控制台与 HTTP 双副本抢最后一个命令名额，释放后四入口可复用')
}
async function deadline(){
  // 同步命令持有 Worker 实例锁。确认进入客体后才从另一副本投递短预算命令，排除客户端主动断开。
  const blocker=row('blocker','console',0)
  const busy=consoleCommand(blocker,'echo '+blocker.seq+' >> ledger; sleep 2')
  let first
  try{
    await until(async()=>(await a.ui('sandboxes')).some(s=>s.sandboxID===primary.sandboxID&&s.inflight),'实例锁占用',5)
    const r=row('deadline','http',1)
    r.budgetMs=200
    const {rid}=await processRun(r,primary,'echo '+r.seq+' >> ledger; printf '+r.seq,r.budgetMs)
    denied(r,'deadline',undefined,504)
    await trace(rid,r)
    assert.ok(r.queueMs>0)
    assert.equal(r.outcome,'timeout')
    // 给调度与回包留余量，但不能等前面 2 秒的任务结束才超时。最后还会逐笔核对写入。
    r.overrunMs=Math.max(0,Math.round((r.totalMs-r.budgetMs)*10)/10)
    assert.ok(r.queueMs < r.budgetMs+300 && r.totalMs < 1000, '排队未在预算内退出')
  }finally{first=await busy}
  assert.equal(blocker.status,200)
  ledger.push(blocker.seq)
  await trace(first.rid,blocker)
  await idle(2)
  console.log('PASS 实例锁竞争触发真实排队超时，短预算请求未获执行机会')
}

// 逐个保留实际进程的 stdout 和 stdin，放行者不会在检查占用前自然退出。
async function startGroup(box,n,kind){
  const launches=await all(Array.from({length:n},async(_,i)=>{
    const r=row(kind,'http',i%2,n)
    const code='echo '+r.seq+' >> ledger; printf '+r.seq+'; read -r word; test "$word" = done'
    const job=await processRun(r,box,code,90000,true)
    if(r.status!==200){denied(r,'queue');return}
    assert.ok(job.pid)
    if(box===primary)ledger.push(r.seq)
    return job
  }))
  const held=launches.filter(Boolean)
  assert.equal(held.length,Math.min(4,n))
  return held
}
async function release(job,cancel=false){
  const {pid,box,r}=job
  const t=clock()
  if(cancel){
    const out=await tool('command_cancel',{pid})
    assert.equal(out.cancelRequested,true)
    r.cancelled=true
  }else{
    const sent=await call(1-r.replica,'/process.Process/SendInput',guest(box),{
      process:{pid},input:{stdin:Buffer.from('done\n').toString('base64')}})
    assert.equal(sent.status,200)
  }
  r.controlMs=ms(t)
  await job.finish()
  r.releaseMs=ms(t)
  await trace(job.rid,r)
  assert.equal(r.outcome,cancel?'cancelled':'success')
}
async function blockedTransfers(){
  const url='/files?path=/home/user/transfer'
  const form=new FormData()
  form.append('file',new Blob(['denied']),'transfer')
  await all(['upload','download'].map(async(kind,i)=>{
    const r=row(kind,'http',i),t=clock()
    const res=await raw(i,url,guest(primary),i?undefined:form)
    assert.equal(res.status,429)
    record(r,t,{status:res.status,data:await res.json()})
    denied(r,'queue')
  }))
}
async function pressure(){
  const file='/home/user/transfer'
  await sdk.files.write(file,'before')
  for(const n of [1,2,4,8]){
    stage='stream-'+n
    await probe('before',n)
    const jobs=await startGroup(primary,n,'stream')
    const q=await quota()
    assert.equal(team(q).usage.commandConcurrency,jobs.length)
    assert.equal(q.usage.concurrency,jobs.length)
    await probe('during',n)
    assert.equal(team(await quota()).usage.commandConcurrency,jobs.length)
    if(n===8){
      await blockedTransfers()
      await limit({concurrency:4})
      const full=row('teamFull','console',1)
      await consoleCommand(full,'echo '+full.seq+' >> ledger')
      denied(full,'team_quota','concurrency')
      await limit({concurrency:null})
      // 单独让 B 也占满四个名额，证明同账号跨 Team 总额不可透支。此阶段仅乙有普通请求的余额。
      const second=await startGroup(neighbor,4,'fillAccount')
      const peak=await quota()
      report.peak={account:peak.usage.concurrency,A:team(peak).usage.concurrency,B:team(peak,b).usage.concurrency}
      assert.deepEqual(report.peak,{account:8,A:4,B:4})
      const rowFull=row('accountFull','console',0)
      await consoleCommand(rowFull,'echo '+rowFull.seq+' >> ledger')
      denied(rowFull,'quota','concurrency')
      await probe('accountFull',n,true)
      assert.equal((await a.quota()).concurrency,8)
      await release(jobs.pop(),true)
      await until(async()=>(await a.quota()).concurrency===7,'取消仅归还一个名额')
      const reuse=row('refill','console',0)
      await consoleCommand(reuse,'echo '+reuse.seq+' >> ledger')
      assert.equal(reuse.status,200)
      ledger.push(reuse.seq)
      for(const job of second)await release(job)
    }
    for(const job of jobs)await release(job)
    await idle(2)
    await probe('after',n)
  }
  assert.equal(await sdk.files.read(file),'before')
  await sdk.files.write(file,'after')
  assert.equal(await sdk.files.read(file),'after')
  const lines=s=>s.trim().split('\n').sort()
  assert.deepEqual(lines(await sdk.files.read('/home/user/ledger')),ledger.toSorted())
  const held=results.filter(r=>r.kind==='fillAccount').map(r=>r.seq)
  const response=await raw(0,'/files?path=/home/user/ledger',guest(neighbor))
  assert.equal(response.status,200)
  assert.deepEqual(lines(await response.text()),held.toSorted())
  for(const [actor,box] of [['B',neighbor],['other',foreign]]){
    const res=await raw(1,'/files?path=/home/user/neighbor',guest(box))
    assert.equal(res.status,200)
    assert.deepEqual(lines(await res.text()),probes.filter(p=>p.actor===actor).map(p=>p.seq).sort())
  }
  report.verifiedWrites={A:ledger.length,B:held.length,probes:probes.length,rejectedWrites:0}
  console.log('PASS 命令阶梯 1/2/4/8、双邻居真实读写、上传下载拒绝、满载取消和逐笔核销')
}
function stats(values){
  if(!values.length)return {count:0}
  const sorted=values.toSorted((a,b)=>a-b)
  const p=n=>sorted[Math.ceil(n*sorted.length)-1]
  return {count:values.length,p50:p(.5),p95:p(.95),max:p(1)}
}
async function run(){
  report.before=await all([usage(a),usage(other)])
  assert.ok(report.before.every(q=>!q.sessions&&!q.concurrency))
  const baseline=await quota()
  report.limits={active:baseline.limits.active,concurrency:baseline.limits.concurrency,session:4,
    createConcurrency:1,restoreConcurrency:1,commandConcurrency:1,reservedActive:1}
  assert.equal(baseline.limits.active,2)
  assert.equal(baseline.limits.concurrency,8)
  assert.deepEqual(team(baseline).overrides,{})
  b=(await a.ui('teams',{name:'在线业务'})).id
  try{
    stage='lifecycle'
    await lifecycle()
    stage='clients'
    sdk=await Sandbox.connect(primary.sandboxID,{...a.opts,apiUrl:api[1],sandboxUrl:api[1],retries:0,timeoutMs:900000})
    await mcp.connect(new StreamableHTTPClientTransport(new URL(api[1]+'/mcp'),{
      requestInit:{headers:{authorization:'Bearer '+a.opts.apiKey}}
    }))
    stage='race'
    await probe('before',0)
    await race()
    stage='deadline'
    await deadline()
    await pressure()
  }finally{
    await mcp.close()
    for(const id of live.keys())await remove(id)
    if(template)await a.ui('templates/'+template.id,undefined,'DELETE')
    await limit({commandConcurrency:null,restoreConcurrency:null,createConcurrency:null,concurrency:null})
    await limit({reservedActive:null},b)
  }
  stage='release'
  await idle(0)
  report.after=await all([usage(a),usage(other)])
  assert.deepEqual(report.after,report.before)
  const final=await quota()
  for(const id of ['demo',b]){
    const {usage,overrides}=team(final,id)
    assert.deepEqual(overrides,{})
    for(const [k,value] of Object.entries(usage))if(/concurrency$/i.test(k))assert.equal(value,0,k)
  }
  report.success=true
}
try{
  await run()
}catch(error){
  report.failure={stage,type:error.name,status:error.status||error.statusCode,
    line:error.stack?.match(/ack-fairness\.mjs:(\d+)/)?.[1]}
  console.error('FAIL J12',JSON.stringify(report.failure))
  process.exitCode=1
}finally{
  report.durationMs=ms(began)
  report.stats={accepted:results.filter(r=>r.status<300).length,rejected429:results.filter(r=>r.status===429).length,
    capacity503:results.filter(r=>r.status===503&&r.reason==='capacity').length,
    timeout504:results.filter(r=>r.status===504&&r.reason==='deadline').length,
    cancelled:results.filter(r=>r.outcome==='cancelled').length,
    refusalMs:stats(results.filter(r=>r.status===429).map(r=>r.totalMs)),
    workerQueueMs:stats(results.map(r=>r.queueMs).filter(Number.isFinite))}
  report.stats.firstStdoutMs={}
  for(const actor of ['B','other']){
    const rows=probes.filter(r=>r.actor===actor&&Number.isFinite(r.stdoutMs))
    const phases=['all',...new Set(rows.map(r=>r.phase))]
    report.stats.firstStdoutMs[actor]=Object.fromEntries(phases.map(phase=>[phase,
      stats(rows.filter(r=>phase==='all'||r.phase===phase).map(r=>r.stdoutMs))]))
  }
  save('ack-fairness',report)
  await all([a,other,admin].map(u=>u.logout()))
}
if(report.success)console.log('PASS J12 双 API 并发、公平及名额回收')
