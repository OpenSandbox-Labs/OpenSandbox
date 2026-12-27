// 运行前先核对隔离命名空间与当前目录的服务身份；测试接收器只监听回环地址，不接入真实通知系统。
import { assert, client, request, root, until } from './runtime.mjs'
import { readFileSync } from 'node:fs'
import { randomBytes } from 'node:crypto'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { exerciseConsole } from './operations-web.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
assert.equal(process.env.OPENSANDBOX_ONCALL_PORT,'19796')
assert.equal(process.env.OPENSANDBOX_OTLP_PORT,'19796')
assert.equal(process.env.OPENSANDBOX_EXPORTER_PORT,'19797')
const tenant=await client(), other=await client('other'), admin=await client('admin'), viewer=await client('viewer')
const operator=async alias=>{
  const {ticket}=await request('/admin/tickets',{'x-admin-key':readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()},{role:'ops',operator:alias})
  const {session}=await request('/ops/login',{'x-opensandbox-ticket':ticket},{})
  return (path,body,method)=>request('/admin/api/'+path,{'x-opensandbox-session':session},body,method)
}
const ops=await operator('1001'), next=await operator('second')
const reject=(promise,status)=>assert.rejects(promise,e=>e.status===status)
await reject(operator('invalid/role'),400)
const reports=[]
const batches=[], rejectedTrace=randomBytes(16).toString('hex')
const server=createServer(async(req,res)=>{
  const chunks=[]
  for await (const data of req) chunks.push(data)
  const event=JSON.parse(Buffer.concat(chunks))
  if(req.url==='/v1/traces'){
    assert.equal(req.method,'POST')
    assert.match(req.headers['content-type'],/^application\/json/)
    assert.ok(!JSON.stringify(event).includes(privateValue))
    const spans=event.resourceSpans.flatMap(r=>r.scopeSpans.flatMap(s=>s.spans))
    for(const span of spans){
      assert.match(span.traceId,/^[0-9a-f]{32}$/)
      assert.match(span.spanId,/^[0-9a-f]{16}$/)
      assert.equal(span.kind,2)
      assert.ok(BigInt(span.startTimeUnixNano)>0 && BigInt(span.endTimeUnixNano)>=BigInt(span.startTimeUnixNano))
    }
    batches.push(spans)
    if(batches.length===1)return res.writeHead(503).end()
    const reject=spans.some(s=>s.traceId===rejectedTrace)
    return res.writeHead(200,{'content-type':'application/json'}).end(JSON.stringify(reject?{partialSuccess:{rejectedSpans:'1'}}:{}))
  }
  assert.deepEqual(Object.keys(event).sort(),['id','kind','severity'])
  assert.equal(req.url,'/opensandbox/oncall')
  const key=req.headers['idempotency-key']
  assert.equal(key,event.id+'.'+event.kind)
  // 首次首报故意失败。后续重试必须使用相同事件键，另一个 API 不应重复产生通知。
  const status=event.kind==='firing'&&!reports.some(e=>e.key===key)?503:204
  reports.push({...event,status,key})
  res.writeHead(status).end()
})
server.listen(19796,'127.0.0.1')
await once(server,'listening')
const metrics=async()=>{
  const res=await fetch('http://127.0.0.1:19797/metrics')
  assert.equal(res.status,200)
  const value=await res.text()
  assert.match(value,/opensandbox_collection_success 1/)
  return value
}
const raw=async(path,headers,data)=>{
  const response=await fetch(root+path,{method:'POST',headers:{'content-type':'application/json',...headers},
    body:Buffer.isBuffer(data)?data:JSON.stringify(data),signal:AbortSignal.timeout(45000)})
  assert.ok(response.ok,path+' HTTP '+response.status)
  return {response,rid:response.headers.get('x-request-id'),traceparent:response.headers.get('traceparent')}
}
const trace=randomBytes(16).toString('hex'),parent=randomBytes(8).toString('hex')
const context='00-'+trace+'-'+parent+'-01'
const privateValue='tenant-only-'+randomBytes(24).toString('hex')
const receipt=async rid=>ops('requests/'+rid)
const waitOutcome=async(rid,outcome)=>until(async()=>{
  const v=await receipt(rid)
  return v.request.outcome===outcome&&v
},'请求终态 '+outcome,10)
const frame=value=>{
  const raw=Buffer.from(JSON.stringify(value)),head=Buffer.alloc(5)
  head.writeUInt32BE(raw.length,1)
  return Buffer.concat([head,raw])
}
let sid, rule, guest
async function stream(payload,timeout,op='Start'){
  const {response,rid}=await raw('/process.Process/'+op,{...guest,'content-type':'application/connect+json','connect-timeout-ms':String(timeout)},frame(payload))
  const reader=response.body.getReader()
  let data=Buffer.alloc(0)
  while(data.length<5 || data.length<5+data.readUInt32BE(1)){
    const msg=await reader.read()
    assert.ok(!msg.done,'缺少进程首帧')
    data=Buffer.concat([data,msg.value])
  }
  const pid=JSON.parse(data.subarray(5,5+data.readUInt32BE(1))).event.start.pid
  return {pid,rid,close:()=>reader.cancel(),finish:async()=>{while(!(await reader.read()).done){}}}
}
const start=(cmd,timeout=8000)=>stream({process:{cmd:'/bin/bash',args:['-c',cmd]}},timeout)
const connect=(pid,timeout=0)=>stream({process:{pid}},timeout,'Connect')
const pool=async()=> (await ops('pools')).find(p=>p.id==='pool-local')
const node=async()=> (await pool()).nodes[0]
const policy=async(mode,extra={})=>{
  const {id,revision}=await node()
  return ops('nodes/'+id,{mode,revision,reason:'专项维护',...extra},'PATCH')
}
try {
  const created=await raw('/sandboxes',{...tenant.login,traceparent:context},{envVars:{TEST_SECRET:privateValue},metadata:{note:privateValue},timeout:300,idleSeconds:180,autoResume:true})
  const box=await created.response.json()
  sid=box.sandboxID
  const nodeId=(await node()).id
  guest={'e2b-sandbox-id':sid,'x-access-token':box.envdAccessToken,traceparent:context}
  const first=await receipt(created.rid)
  const span=first.request.trace
  assert.equal(span.id,trace)
  assert.equal(span.parent,parent)
  assert.equal(created.traceparent,'00-'+trace+'-'+span.span+'-01')
  assert.equal(span.worker.parent,span.span)
  assert.equal(span.worker.traceId,trace)
  assert.equal(span.worker.node,nodeId)
  assert.equal(span.worker.pool,'pool-local')
  assert.equal(span.worker.generation,1)
  assert.ok(span.stages.startup>0 && span.stages.queue>=0)
  assert.deepEqual(first.events.map(e=>e.action),['scheduled','create'])
  await until(async()=>batches.length>1,'链路出口重试')
  assert.deepEqual(batches[0],batches[1])
  assert.ok(batches[1].some(v=>v.traceId===trace && v.spanId===span.span && v.parentSpanId===parent))
  assert.ok(batches[1].some(v=>v.spanId===span.worker.span && v.parentSpanId===span.span))
  for(const q of [sid,created.rid,trace,nodeId,'pool-local','demo','默认工作区']){
    assert.ok((await ops('requests?q='+encodeURIComponent(q))).some(r=>r.rid===created.rid))
  }
  assert.deepEqual(await other.ui('requests?q='+trace),[])
  assert.equal((await tenant.ui('requests?q='+trace))[0].trace.worker,undefined)
  const malformed=await raw('/console/sandboxes/'+sid+'/tool',{...tenant.login,traceparent:'00-'+'0'.repeat(32)+'-'+parent+'-00'},
    {type:'shell',code:'echo '+privateValue+'; exit 2'})
  await malformed.response.text()
  const failed=await receipt(malformed.rid)
  assert.equal(failed.request.trace.parent,null)
  assert.equal(failed.request.outcome,'failed')
  assert.equal(failed.request.status,200)
  assert.ok(failed.request.trace.stages.execute>=0 && failed.request.trace.stages.commit>=0)
  assert.ok(failed.request.trace.stages.prepare>=0 && failed.request.trace.stages.guestRpc>=0)
  assert.ok(failed.request.trace.inputBytes>0 && failed.request.trace.outputBytes>0)
  await reject(viewer.ui('requests/'+malformed.rid+'/export',{reason:'无权限导出'}),403)
  await reject(request('/admin/api/requests/'+malformed.rid,tenant.login),403)
  await reject(ops('requests/'+malformed.rid+'/export',{}),400)
  const evidence=await ops('requests/'+malformed.rid+'/export',{reason:'CASE-123'})
  assert.equal(evidence.export.actor,'operator/ops/1001')
  assert.ok((await ops('audit?q='+malformed.rid)).some(a=>a.action==='trace.export'&&a.detail==='CASE-123'))
  for (const v of [evidence,first,await ops('requests'),await ops('events'),await ops('audit'),await ops('sandboxes'),await ops('sandboxes/'+sid)]) {
    const text=JSON.stringify(v)
    assert.ok(!text.includes(privateValue)&&!text.includes(box.envdAccessToken)&&!text.includes('TEST_SECRET'))
  }
  console.log('PASS W3C 网关与 Worker 追踪、按节点和工作区检索、失败结果、权限和证据导出')

  const tool='/console/sandboxes/'+sid+'/tool'
  const skipped=randomBytes(16).toString('hex')
  for(const [id,flags] of [[skipped,'00'],[rejectedTrace,'01']]){
    const run=await raw(tool,{...tenant.login,traceparent:'00-'+id+'-'+parent+'-'+flags},{type:'shell',code:'true'})
    assert.equal((await run.response.json()).exitCode,0)
  }
  const exportHealth=async state=>(await ops('incidents?q=trace_delivery')).some(i=>i.state===state)
  await until(()=>exportHealth('open'),'链路投递部分拒收告警')
  await tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'true'})
  await until(()=>exportHealth('resolved'),'链路投递恢复')
  assert.equal(batches.filter(b=>b.some(s=>s.traceId===rejectedTrace)).length,1)
  assert.ok(!batches.flat().some(s=>s.traceId===skipped))
  console.log('PASS 本机 OTLP/HTTP 接收、采样和脱敏、503 重试、部分拒收告警和独立恢复')

  rule=await tenant.ui('rules',{name:'值班演练',metric:'active',threshold:1})
  const alarm=await until(async()=> (await ops('incidents?q='+rule.id))[0],'触发告警')
  const incident='incidents/'+alarm.id
  const status=async()=> (await ops(incident)).incident
  const deliveries=kind=>reports.filter(e=>e.id===alarm.id && e.kind===kind)
  await until(async()=>deliveries('firing').length>=2,'首报重试')
  assert.deepEqual(deliveries('firing').map(e=>e.status),[503,204])
  await until(async()=>deliveries('escalated').length===1,'超时升级')
  const revision=(await status()).revision
  const claim={action:'ack',reason:'确认影响范围',revision}
  await reject(viewer.ui(incident,claim),403)
  await reject(other.ui(incident,claim),404)
  const race=await Promise.allSettled([ops(incident,claim),next(incident,claim)])
  assert.equal(race.filter(r=>r.status==='fulfilled').length,1)
  assert.equal(race.find(r=>r.status==='rejected').reason.status,409)
  const [owner,second]=race[0].status==='fulfilled'?[ops,next]:[next,ops]
  const handoff={action:'handoff',revision:(await status()).revision,reason:'确认低风险，交下一班跟进'}
  await reject(second(incident,handoff),403)
  await owner(incident,handoff)
  const ack=await second(incident,{...claim,revision:(await status()).revision})
  assert.equal((await tenant.ui('incidents?q='+alarm.id))[0].assignee,'operator/oncall')
  await reject(tenant.ui(incident,{action:'mute',seconds:30,revision:ack.revision}),403)
  await second(incident,{action:'mute',seconds:30,reason:'诊断期间限时静默',revision:ack.revision})
  assert.equal((await status()).state,'muted')
  console.log('PASS 真实回环首报失败重试、双副本通知去重、升级、并发认领、交班与静默')

  for (const [cmd,timeout,outcome,code] of [['exit 124',5000,'failed',124],['exit 137',5000,'failed',137],['sleep 4',400,'timeout',124]]) {
    const run=await start(cmd,timeout)
    await run.finish()
    const record=await waitOutcome(run.rid,outcome)
    assert.equal(record.request.status,200)
    assert.equal(record.request.trace.exitCode,code)
    assert.ok(record.request.trace.stages.stream>=0)
    const {headers,firstFrame,lastFrame}=record.request.trace.stages
    assert.ok(headers<=firstFrame && firstFrame<=lastFrame && lastFrame<=record.request.ms)
    assert.ok(record.request.trace.outputBytes>0)
  }
  const active=await start('exec sleep 40',0)
  const timed=await connect(active.pid,350)
  await timed.finish()
  await waitOutcome(timed.rid,'reader_timeout')
  const readers=await Promise.all([connect(active.pid),connect(active.pid),connect(active.pid)])
  await reject(tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'true'}),429)
  assert.ok((await ops('incidents?q='+sid)).some(i=>i.reason==='queue'))
  await Promise.all(readers.map(r=>r.close()))
  await waitOutcome(readers[0].rid,'reader_closed')
  const signal=await raw('/process.Process/SendSignal',guest,{process:{pid:active.pid},signal:'SIGNAL_SIGKILL'})
  await signal.response.text()
  await active.finish()
  const killed=await waitOutcome(active.rid,'cancelled')
  assert.equal(killed.request.trace.exitCode,137)
  await until(async()=>batches.flat().some(s=>s.spanId===killed.request.trace.span&&s.attributes.some(a=>
    a.key==='opensandbox.outcome' && a.value.stringValue==='cancelled')),'链路只导出流式终态')
  assert.equal(batches.flat().filter(s=>s.spanId===killed.request.trace.span).length,1)
  await tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'true'})
  const totals=(await ops('monitor?sid='+sid)).totals
  assert.ok(totals.failed>=3 && totals.cancelled===1 && totals.timeouts===1 && totals.readerTimeouts===1 && totals.disconnected>=1)
  const metricsText=await metrics()
  assert.match(metricsText,/opensandbox_request_outcomes_window\{outcome="cancelled"\} 1/)
  assert.match(metricsText,/opensandbox_request_stage_ms\{stage="queue"/)
  assert.match(metricsText,/opensandbox_request_stage_ms\{stage="firstFrame"/)
  assert.match(metricsText,/opensandbox_request_stage_ms\{stage="lastFrame"/)
  for(const value of [privateValue,trace,sid,killed.request.rid,box.envdAccessToken])assert.ok(!metricsText.includes(value))
  console.log('PASS Connect 建流后的失败、真实超时、取消、读者断开与超时、并发队列告警和低基数指标')

  const before=await node()
  await reject(viewer.ui('nodes/'+nodeId,{mode:'paused',revision:before.revision,reason:'只读'},'PATCH'),403)
  await reject(policy('ready',{limits:{active:0}}),403)
  const limited=await admin.ui('nodes/'+nodeId,{revision:before.revision,limits:{active:0},reason:'封闭容量'},'PATCH')
  assert.equal((await pool()).admission,'saturated')
  assert.equal((await pool()).readyNodes,0)
  assert.equal((await tenant.ui('me')).pools.find(p=>p.id==='pool-local').available,false)
  assert.match(await metrics(),/opensandbox_pool_saturated\{pool="pool-local"\} 1/)
  const beforeRefusal=(await ops('monitor')).totals
  await reject(tenant.api('/sandboxes',{}),503)
  const refused=(await ops('monitor')).totals
  assert.equal(refused.errors,beforeRefusal.errors+1)
  assert.equal(refused.failed,beforeRefusal.failed)
  assert.ok((await ops('requests?status=service_error')).some(r=>r.reason==='capacity' && r.status===503))
  assert.match(await metrics(),/opensandbox_request_outcomes_window\{outcome="service_error"\} [1-9]/)
  await admin.ui('nodes/'+nodeId,{revision:limited.revision,limits:before.limits,reason:'恢复容量'},'PATCH')
  await policy('paused')
  await reject(tenant.api('/sandboxes',{}),503)
  await reject(policy('ready',{revision:before.revision}),409)
  assert.equal((await tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'true'})).exitCode,0)
  await policy('ready')
  assert.equal((await pool()).admission,'ready')
  await until(async()=> (await status()).state==='acknowledged','静默到期恢复认领',38)
  assert.equal(deliveries('firing').length,2)
  assert.equal(deliveries('escalated').length,1)
  const d=await ops('nodes/'+nodeId+'/drain',{confirm:nodeId,revision:(await node()).revision,reason:'计划停机'})
  assert.ok(d.paused.includes(sid))
  assert.equal((await request('/sandboxes/'+sid,tenant.login)).state,'paused')
  await until(async()=>deliveries('resolved').length===1,'恢复投递',20)
  const closed=await until(async()=>{
    const detail=await ops(incident)
    return detail.deliveries.some(v=>v.kind==='resolved'&&v.delivered)&&detail
  },'恢复通知写入交班时间线')
  assert.equal(closed.incident.state,'resolved')
  assert.ok(closed.incident.hits>=2 && closed.incident.resolved_at>closed.incident.first_at)
  assert.deepEqual(closed.changes.map(v=>v.action),['alert.escalated','alert.ack','alert.handoff','alert.ack','alert.mute','alert.expired'])
  assert.ok(closed.changes.some(v=>v.reason===handoff.reason))
  assert.ok(closed.deliveries.every(v=>v.delivered))
  await policy('ready')
  const wake=await raw('/console/sandboxes/'+sid+'/tool',tenant.login,{type:'shell',code:'true'})
  await wake.response.text()
  const woke=await receipt(wake.rid)
  assert.ok(woke.request.trace.stages.wake>0 && woke.request.trace.worker.generation===2)
  assert.equal(first.request.trace.worker.generation,(await receipt(created.rid)).request.trace.worker.generation)
  console.log('PASS 零容量拒绝、停调保留既有任务、过期版本拒绝、排空及恢复、静默到期和交班时间线')
  await exerciseConsole({rid:malformed.rid,alarm:alarm.id,node:nodeId,ops,privateValue})
} finally {
  if(rule) await tenant.ui('rules/'+rule.id,undefined,'DELETE')
  // 创建时用了受保护的变量，清理也必须使用原工作区授权，不能换成权限较低的引导 Key。
  if(sid) await request('/sandboxes/'+sid,tenant.login,undefined,'DELETE',[404])
  await Promise.all([admin.logout(),tenant.logout(),other.logout(),viewer.logout()])
  server.closeAllConnections()
  server.close()
}
