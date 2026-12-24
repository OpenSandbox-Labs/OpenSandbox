// 只在本次验收空间内比较真实交互。计时在客户端完成，Worker 排队时间单独从请求记录读取。
import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync, statfsSync } from 'node:fs'
import { arch, availableParallelism, freemem, loadavg, release, totalmem } from 'node:os'
import { assert, client, root, save, sleep, testReplica, until } from './runtime.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
for(const port of [env.OPENSANDBOX_PORT,env.OPENSANDBOX_SECOND_PORT])assert.ok(!['8787','18789'].includes(port))
assert.notEqual(env.OPENSANDBOX_PORT,env.OPENSANDBOX_SECOND_PORT)
const all=['cold','warm','async','manual','auto','pressure']
const cases=env.OPENSANDBOX_PERF_CASES?.split(',')||all
const rounds=Number(env.OPENSANDBOX_PERF_ROUNDS||3), budget=Number(env.OPENSANDBOX_PERF_MAX_CONCURRENCY||8)
assert.ok(cases.every(k=>all.includes(k))&&new Set(cases).size===cases.length)
assert.ok(Number.isInteger(rounds)&&rounds>=1&&rounds<=12)
assert.ok(Number.isInteger(budget)&&budget>=1&&budget<=32)
const shape={cpuCount:0.5,memoryMB:256,diskSizeMB:64}
const config={cases,rounds,budget,shape,pollMs:15,holdMs:200,jobMs:150,apiReplicas:2}
const started=performance.now()
const report={timeUTC:new Date().toISOString(),config,samples:[],errors:[]}
const dir=env.OPENSANDBOX_STATE+'/runs/'+env.OPENSANDBOX_NAMESPACE+'/worker/'+(env.OPENSANDBOX_NODE||'node-local')
const clock=()=>performance.now()
const ms=start=>Math.round((clock()-start)*10)/10
const usageKeys=['sessions','active','cpuCount','memoryMB','diskSizeMB','concurrency','snapshots','volumes','templates']
const usage=q=>Object.fromEntries(usageKeys.map(k=>[k,q[k]]))
const resources=()=>{
  const fs=statfsSync(dir)
  return {freeMemoryBytes:freemem(),freeStorageBytes:fs.bavail*fs.bsize,load:loadavg()}
}
const failure=e=>e.status||e.code||e.name
const post=(url,headers,body)=>fetch(url,{method:'POST',headers:{'content-type':'application/json',...headers},
  body:JSON.stringify(body),signal:AbortSignal.timeout(30000),redirect:'error'})
function stdout(r){
  assert.equal(r.exitCode,0)
  return Buffer.from(r.stdout,'base64').toString()
}
async function shell(user,sid,code){
  return stdout(await user.ui('sandboxes/'+sid+'/tool',{type:'shell',code}))
}
async function timed(row,key,run){
  row.stage=key
  const t=clock()
  try{return await run()}finally{row[key+'Ms']=ms(t)}
}

// 首个协议帧带执行号，首个可见输出才带有任务内容。不能用响应头到达时间代替二者。
async function code(box,marker,count,row,start,delay=config.holdMs){
  const program=`${count===1?'let n=40;':''}console.log('${marker}'); { const t=Date.now(); while(Date.now()-t<${delay}){} } ++n`
  const reply=await post(root+'/execute',{'e2b-sandbox-id':box.sandboxID,
    'x-access-token':box.envdAccessToken,'e2b-traffic-access-token':box.trafficAccessToken},
    {language:'javascript',code:program,seconds:10})
  assert.equal(reply.status,200)
  const frames=[], decoder=new TextDecoder()
  let rest=''
  for await(const bytes of reply.body){
    const lines=(rest+decoder.decode(bytes,{stream:true})).split('\n')
    rest=lines.pop()
    for(const line of lines){
      const event=JSON.parse(line)
      if(!frames.length)row.firstFrameMs=ms(start)
      if(event.type==='stdout')row.stdoutMs=ms(start)
      frames.push(event)
    }
  }
  row.doneMs=ms(start)
  assert.equal(rest+decoder.decode(),'')
  assert.deepEqual(frames.map(e=>e.type),['number_of_executions','stdout','result','done'])
  assert.equal(frames[0].execution_count,count)
  assert.equal(frames[0].execution_id,frames[3].execution_id)
  assert.equal(frames[1].text,marker+'\n')
  assert.equal(frames[2].text,String(40+count))
  assert.equal(frames[3].status,'ok')
}

async function submit(user,args,row,remember,start){
  const reply=await post(root+'/v2/sandboxes',{'x-api-key':user.opts.apiKey,
    'idempotency-key':randomUUID(),prefer:'respond-async'},args)
  const receipt=await reply.json()
  row.ackMs=ms(start)
  row.status=reply.status
  if(receipt.sandboxID)remember(user,receipt.sandboxID)
  assert.equal(reply.status,202)
  assert.equal(receipt.status,'pending')
  assert.equal(receipt.operationID,'op-'+receipt.sandboxID)
  const path='/operations/'+receipt.operationID
  assert.equal(reply.headers.get('location'),path)
  // 轮询给出客户端首次观察到就绪的上界，同时保留最后一次 pending 请求开始时间。
  row.stage='ready'
  row.polls=0
  do{
    const sent=ms(start)
    const op=await user.api(path)
    row.polls++
    assert.equal(op.sandboxID,receipt.sandboxID)
    if(op.status==='succeeded'){
      row.readyMs=ms(start)
      row.ackToReadyMs=+(row.readyMs-row.ackMs).toFixed(1)
      assert.equal(op.sandboxState,'running')
      return op
    }
    assert.equal(op.status,'pending')
    row.lastPendingMs=sent
    await sleep(config.pollMs)
  }while(ms(start)<30000)
  assert.fail('异步创建未就绪')
}

async function interaction(user,template,row,remember){
  const mode=row.scenario, marker=randomUUID()
  const rule='templates/'+template.id+'/prewarm'
  const args={templateID:template.id,timeout:180,idleSeconds:120,autoResume:true}
  let slot
  if(mode==='warm'){
    slot=await timed(row,'prepare',()=>user.ui(rule,{minIdle:0,maxIdle:1,ttlSeconds:90}))
    assert.equal(slot.idle,1)
  }
  row.stage='create'
  const t=clock()
  const box=mode==='async'?await submit(user,args,row,remember,t):await user.api('/sandboxes',args)
  const sid=box.sandboxID, path='/sandboxes/'+sid
  if(mode!=='async'){
    remember(user,sid)
    row.readyMs=ms(t)
    assert.equal(box.state,'running')
  }
  const out=await timed(row,'firstCommand',()=>shell(user,sid,'printf %s '+marker+' > marker && cat marker'))
  row.toFirstCommandMs=ms(t)
  assert.equal(out,marker)
  const info=mode==='async'?await user.api(path):box
  assert.equal(info.build,template.build)
  assert.deepEqual([info.cpuCount,info.memoryMB,info.diskSizeMB],Object.values(shape))
  row.layer=info.startup.layer
  row.workerMs=info.startup.workerMs
  assert.equal(row.layer,mode==='warm'?'warm':'image')
  assert.ok(row.workerMs>=0)
  if(mode==='warm'){
    const state=await user.ui(rule)
    assert.equal(state.idle,0)
    assert.equal(state.hits,slot.hits+1)
    row.prewarmMs=info.startup.prewarmMs
    assert.ok(row.prewarmMs>=0)
  }
  if(mode==='async')return
  row.stage='code'
  if(mode==='cold'||mode==='warm')return code(box,marker,1,row,clock())

  await code(box,marker,1,{},clock(),0)
  await timed(row,'pause',()=>user.api(path+'/pause',{}))
  const paused=await user.ui(path.slice(1))
  assert.equal(paused.state,'paused')
  assert.equal(paused.populated,false)
  assert.ok(paused.snapshotBytes>0)
  row.snapshotBytes=paused.snapshotBytes
  const q=await user.quota()
  for(const k of ['active','cpuCount','memoryMB'])assert.equal(q[k],report.before[0][k])
  // 显式路径从 resume 发起计时，自动路径直接复用原访问令牌，均用同一内存变量和文件校验。
  const wake=clock()
  if(mode==='manual')await timed(row,'resume',()=>user.api(path+'/resume',{}))
  row.stage='wake'
  await code(box,marker,2,row,wake)
  const live=await user.ui(path.slice(1))
  assert.equal(live.generation,paused.generation+1)
  assert.equal(live.state,'running')
  assert.equal(live.populated,true)
  assert.equal(await shell(user,sid,'cat marker'),marker)
}

async function pressure(a,b,replica,row,remember){
  const launch=async user=>{
    const {sandboxID:id}=await user.api('/sandboxes',{...shape,timeout:180,idleSeconds:120})
    remember(user,id)
    const marker=randomUUID()
    assert.equal(await shell(user,id,'printf %s '+marker+' > marker && cat marker'),marker)
    return {id,marker}
  }
  const own=await launch(a), other=await launch(b)
  const probe=async()=>assert.equal(await shell(b,other.id,'cat marker'),other.marker)
  const ledger=[]
  row.levels=[]
  for(let n=1;;n=Math.min(2*n,budget)){
    row.stage='parallel-'+n
    const tier={parallel:n,jobs:[]}
    row.levels.push(tier)
    await timed(tier,'before',probe)
    const ids=new Map()
    const begin=clock()
    const batch=Promise.allSettled(Array.from({length:n},async(_,i)=>{
      const job={seq:n+'-'+i,replica:i%2}
      tier.jobs.push(job)
      const start=clock()
      try{
        const origin=i%2?replica:root
        const reply=await post(origin+'/console/sandboxes/'+own.id+'/tool',a.login,
          {type:'shell',code:`sleep ${config.jobMs/1000} && echo ${job.seq} >> ledger && cat marker`})
        job.status=reply.status
        const body=await reply.json()
        job.totalMs=ms(start)
        if(reply.status===429){
          assert.ok(['queue','quota','team_quota'].includes(body.reason))
          job.reason=body.reason
          return
        }
        assert.equal(reply.status,200)
        assert.equal(stdout(body),own.marker)
        ledger.push(job.seq)
        ids.set(reply.headers.get('x-request-id'),job)
      }catch(e){job.totalMs=ms(start);job.error=failure(e);throw e}
    })).then(results=>{tier.batchMs=ms(begin);return results})
    // 确认突发真的在途再启动邻居探针。即使探针失败，也等两副本收齐，避免删除仍在使用的实例。
    let results
    try{
      do{
        tier.inflight=(await a.quota()).concurrency
        if(!tier.inflight)await sleep(5)
      }while(!tier.inflight&&ms(begin)<3000)
      assert.ok(tier.inflight>0)
      tier.probeStartedMs=ms(begin)
      await timed(tier,'during',probe)
    }finally{results=await batch}
    const rejected=results.find(r=>r.status==='rejected')
    if(rejected)throw rejected.reason
    assert.ok(tier.probeStartedMs<tier.batchMs,'探针与突发没有重叠')
    await timed(tier,'after',probe)
    tier.rejected429=tier.jobs.filter(j=>j.status===429).length
    tier.accepted=n-tier.rejected429
    assert.ok(tier.accepted>0)
    assert.equal(ids.size,tier.accepted)
    // 请求号只在本地内存中关联，不写入报告。排队时间取 Worker 获取实例锁的实测值。
    const traces=await a.ui('requests?q='+own.id)
    for(const [id,job] of ids){
      job.queueMs=traces.find(r=>r.rid===id)?.trace.stages.queue
      assert.ok(Number.isFinite(job.queueMs)&&job.queueMs>=0)
    }
    assert.deepEqual((await shell(a,own.id,'cat ledger')).trim().split('\n').sort(),ledger.sort())
    assert.equal((await a.quota()).concurrency,0)
    delete tier.stage
    if(tier.rejected429||n===budget){
      row.stop=tier.rejected429?'limit':'budget'
      break
    }
  }
}

function distribution(rows){
  const fields={}
  for(const r of rows)for(const [k,v] of Object.entries(r)){
    if(k.endsWith('Ms')&&Number.isFinite(v))(fields[k]??=[]).push(v)
  }
  for(const [k,v] of Object.entries(fields)){
    v.sort((a,b)=>a-b)
    const n=v.length
    fields[k]={n,p50:v[Math.ceil(n*.5)-1],p95:v[Math.ceil(n*.95)-1],max:v.at(-1)}
  }
  return fields
}
function summarize(){
  const summary={}
  for(const scenario of cases){
    const samples=report.samples.filter(r=>r.scenario===scenario)
    const passed=samples.filter(r=>r.ok)
    const item=summary[scenario]={passed:passed.length,failed:samples.length-passed.length,...distribution(passed)}
    if(scenario==='pressure'){
      const tiers=passed.flatMap(r=>r.levels)
      item.levels=[...new Set(tiers.map(t=>t.parallel))].map(parallel=>{
        const levels=tiers.filter(t=>t.parallel===parallel)
        const jobs=levels.flatMap(t=>t.jobs)
        const ok=jobs.filter(j=>j.status===200)
        return {parallel,accepted:ok.length,rejected429:jobs.length-ok.length,
          ...distribution(ok),batchMs:distribution(levels).batchMs,
          neighbor:distribution(levels.map(({beforeMs,duringMs,afterMs})=>({beforeMs,duringMs,afterMs})))}
      })
    }
  }
  report.summary=summary
  report.failed=report.errors.length+report.samples.filter(r=>!r.ok).length
  const jobs=report.samples.flatMap(r=>r.levels||[]).flatMap(t=>t.jobs)
  report.rejected429=jobs.filter(j=>j.reason).length
  report.failedJobs=jobs.filter(j=>j.error).length
}

async function sample(a,b,replica,template,scenario,round){
  const row={scenario,round,stage:'setup',ok:false}
  report.samples.push(row)
  const active=[]
  function remember(user,id){
    assert.match(id,/^rl-[a-z0-9]+$/)
    active.push({user,id})
  }
  const start=clock()
  try{
    if(scenario==='pressure')await pressure(a,b,replica,row,remember)
    else await interaction(a,template,row,remember)
    delete row.stage
  }catch(e){row.error=failure(e)}
  for(const {user,id} of active){
    const release=clock()
    try{
      await user.api('/sandboxes/'+id,undefined,'DELETE')
      row[user===a?'releaseMs':'neighborReleaseMs']=ms(release)
      const cg='/sys/fs/cgroup/'+id+'/cgroup.events'
      assert.ok(!existsSync(cg)||!readFileSync(cg,'utf8').includes('populated 1'))
      assert.ok(!existsSync(dir+'/'+id))
      const index=user===a?0:1
      const q=usage(await user.quota())
      // 共享模板在整批结束后删除，其他用量应在每次销毁后立即回到底线。
      assert.deepEqual(q,{...report.before[index],templates:report.before[index].templates+(user===a&&template?1:0)})
    }catch(e){row.releaseError=failure(e)}
  }
  row.elapsedMs=ms(start)
  row.ok=!row.error&&!row.releaseError
  console.log(row.ok?'PASS':'FAIL',scenario,round,row.elapsedMs+' ms',row.stage||'',row.error||row.releaseError||row.stop||'')
}

const users=[]
let template
try{
  const replica=await testReplica()
  for(const role of ['demo','other','admin'])users.push(await client(role))
  const [a,b,admin]=users
  const accounts=await Promise.all([a.ui('quota'),b.ui('quota')])
  assert.notEqual(accounts[0].account,accounts[1].account)
  report.before=accounts.map(x=>usage(x.usage))
  const nodes=(await admin.ui('pools')).flatMap(p=>p.nodes)
  report.environment={arch:arch(),kernel:release(),node:process.version,cpus:availableParallelism(),
    totalMemoryBytes:totalmem(),kvm:existsSync('/dev/kvm'),before:resources(),
    workers:nodes.map(({limits,health})=>({limits,runtime:health.runtime,cgroupV2:health.cgroupV2})),
    quotas:accounts.map(x=>({account:x.limits,team:x.teams[0].limits}))}
  if(cases.some(k=>k!=='pressure')){
    template=await a.ui('templates',{name:'perf-'+randomUUID().slice(0,10),base:'base',...shape})
    assert.equal(template.status,'ready')
  }
  for(let i=1;i<=rounds;i++)for(const mode of cases)await sample(a,b,replica,template,mode,i)
}catch(e){report.errors.push({stage:'setup',error:failure(e)})}
finally{
  async function cleanup(stage,fn){
    try{await fn()}catch(e){report.errors.push({stage,error:failure(e)})}
  }
  if(template){
    const path='templates/'+template.id
    if(cases.includes('warm'))await cleanup('prewarm',()=>users[0].ui(path+'/prewarm',undefined,'DELETE'))
    await cleanup('template',()=>users[0].ui(path,undefined,'DELETE'))
  }
  if(report.before)await cleanup('usage',async()=>{
    await until(async()=>{
      report.after=await Promise.all(users.slice(0,2).map(async u=>usage(await u.quota())))
      return JSON.stringify(report.before)===JSON.stringify(report.after)
    },'租户资源归还',5)
    if(report.environment)report.environment.after=resources()
  })
  for(const user of users)await cleanup('logout',()=>user.logout())
  summarize()
  report.ok=!report.failed
  report.elapsedMs=ms(started)
  save('performance',report)
  console.log(report.ok?'PASS':'FAIL','performance',report.samples.length,'样本',report.failed,'失败',report.rejected429,'次限流',report.elapsedMs+' ms',report.errors)
  if(report.failed)process.exitCode=1
}
