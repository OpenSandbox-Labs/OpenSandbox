// 仅测试本次独立部署。所有身份和监控地址都来自测试脚本，拒绝重定向至其他服务。
import { assert, client, request, root, sleep, until } from './runtime.mjs'
import { readFileSync, statSync } from 'node:fs'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { spawnSync } from 'node:child_process'

const env=process.env, state=env.OPENSANDBOX_STATE
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(state,/\/\.cache\/monitor-test\.[A-Za-z0-9]+\/state$/)
const origin=name=>{
  const port=env['OPENSANDBOX_'+name+'PORT']
  assert.match(port,/^\d{1,5}$/)
  return 'http://127.0.0.1:'+port
}
assert.equal(root,origin(''))
const addresses={opensandbox:origin('EXPORTER_'),node:origin('NODE_EXPORTER_'),prometheus:origin('PROMETHEUS_'),alertmanager:origin('ALERTMANAGER_')}
const grafana=origin('GRAFANA_')
const local=file=>readFileSync(state+'/'+file,'utf8').trim()
function monitorPid(app){
  const pid=Number(local(app+'.pid')),uid=Number(local('monitor-uid'))
  assert.ok(Number.isSafeInteger(pid)&&pid>1)
  assert.ok(uid>0&&statSync('/proc/'+pid).uid===uid)
  const actual=statSync('/proc/'+pid+'/exe'),expected=statSync(local('monitor-home')+'/bin/'+app)
  assert.ok(expected.dev===actual.dev&&expected.ino===actual.ino)
  return pid
}
const reject=(promise,status)=>assert.rejects(promise,e=>e.status===status)
const [admin,viewer,tenant]=await Promise.all([client('admin'),client('viewer'),client()])
const get=async(url,headers={},body)=>{
  const r=await fetch(url,{method:body?'POST':'GET',headers:{'content-type':'application/json',...headers},
    body:body&&JSON.stringify(body),redirect:'error',signal:AbortSignal.timeout(8000)})
  assert.ok(r.ok,new URL(url).pathname+' HTTP '+r.status)
  return r.json()
}
const prom=async route=>{
  const response=await get(addresses.prometheus+'/api/v1/'+route)
  assert.equal(response.status,'success')
  return response.data
}
const query=async expr=>(await prom('query?query='+encodeURIComponent(expr))).result
const value=async expr=>Number((await query(expr))[0]?.value[1])
const wait=(fn,label,seconds=30)=>until(async()=>{
  const result=await fn()
  if(!result) await sleep(800)
  return result
},label,seconds)
async function verifyTargets(){
  for(const app of ['prometheus','grafana','node_exporter','alertmanager']) monitorPid(app)
  await wait(async()=>await value('sum(up)')===4,'采集目标')
  const stack=await viewer.ui('stack')
  for(const [name,address] of Object.entries({prometheus:addresses.prometheus,alertmanager:addresses.alertmanager,grafana}))
    assert.equal(stack[name],address)
  assert.equal(stack.grafanaReady,true)
  assert.deepEqual(stack.targets.map(t=>t.job).sort(),Object.keys(addresses).sort())
  assert.ok(stack.targets.every(t=>t.health==='up'&&Date.parse(t.last)&&t.duration>0))
  const {activeTargets}=await prom('targets?state=active')
  assert.equal(activeTargets.length,4)
  for(const t of activeTargets) assert.equal(t.scrapeUrl,addresses[t.labels.job]+'/metrics')
  const {activeAlertmanagers}=await prom('alertmanagers')
  assert.deepEqual(activeAlertmanagers.map(t=>t.url),[addresses.alertmanager+'/api/v2/alerts'])
  assert.equal(await value('opensandbox_collection_success'),1)
  const dependencies=await query('opensandbox_dependency_up == 1')
  assert.deepEqual(dependencies.map(s=>s.metric.dependency).sort(),['api','postgres','redis'])
  assert.ok(await value('node_memory_MemAvailable_bytes')>0)
  await reject(viewer.ui('stack/test',{}),403)
  await reject(request('/internal/alerts',{},{alerts:[]}),403)
  console.log('PASS 采集四个回环目标，核对宿主、业务、数据库、缓存、服务及管理台权限')
}

async function verifyDashboards(sid){
  await wait(async()=>await value('opensandbox_sandboxes{state="running"}')===1,'沙箱采集')
  const data=JSON.stringify(await query('{__name__=~"opensandbox_.+"}'))
  assert.ok(!data.includes(sid)&&!data.includes('private-monitor-fixture'),'业务标识不能作为指标标签')
  assert.ok(await value('node_filesystem_avail_bytes{mountpoint="/"}')>0)
  assert.equal(await value('count(node_filesystem_avail_bytes{mountpoint!="/"}) or vector(0)'),0)
  const noLogin=await fetch(grafana+'/api/dashboards/uid/opensandbox-runtime',{redirect:'manual'})
  assert.equal(noLogin.status,401)
  // 只使用当前临时 Grafana 初始用户。查询持久化面板中的表达式，确保实际经过数据源代理。
  const auth={authorization:'Basic '+Buffer.from('opensandbox-admin:'+local('grafana.key')).toString('base64')}
  const api=(route,body)=>get(grafana+'/api/'+route,auth,body)
  for(const [uid,url] of [['opensandbox-prom',addresses.prometheus],['opensandbox-alert',addresses.alertmanager]])
    assert.equal((await api('datasources/uid/'+uid)).url,url)
  const expected={'opensandbox-runtime':1,'opensandbox-tenants':await value('opensandbox_accounts'),'opensandbox-capacity':1}
  assert.ok(expected['opensandbox-tenants']>=2)
  const requestData=async queries=>{
    const now=Date.now()
    const {results}=await api('ds/query',{queries,from:String(now-60000),to:String(now)})
    for(const q of queries) assert.equal(results[q.refId].status,200,'面板 '+q.refId)
    return results
  }
  const gauges=[]
  for(const [uid,n] of Object.entries(expected)){
    const {dashboard}=await api('dashboards/uid/'+uid)
    assert.equal(dashboard.uid,uid)
    assert.equal(dashboard.panels.length,10)
    const queries=dashboard.panels.map((panel,i)=>({
      refId:String.fromCharCode(65+i),datasource:{type:'prometheus',uid:'opensandbox-prom'},
      expr:panel.targets[0].expr,instant:true,range:false,intervalMs:5000,maxDataPoints:300
    }))
    const results=await requestData(queries)
    assert.equal(results.A.frames[0].data.values[1][0],n,uid+' 首个面板读数')
    const index=uid==='opensandbox-tenants'?3:0
    const gauge=dashboard.panels[index]
    assert.equal(gauge.fieldConfig.defaults.noValue,'未知')
    assert.deepEqual(gauge.options.reduceOptions.calcs,['last'])
    gauges.push({...queries[index],instant:false,range:true,refId:uid})
  }
  console.log('PASS Grafana 双数据源、匿名拒绝、三张仪表盘共 30 个查询与真实沙箱、账户、节点读数')
  // 用与看板相同的范围查询验证断采。保留历史趋势，但当前值不能沿用上一个有效读数。
  const last=async()=>{
    const results=await requestData(gauges)
    return gauges.map(q=>results[q.refId].frames[0].data.values[1].at(-1))
  }
  const healthy=async()=>{
    const [running,rejected,nodes]=await last()
    return running===1&&rejected===0&&nodes===1
  }
  await wait(healthy,'健康时沙箱、限流和节点读数')
  run('./target/debug/opensandbox','exporter-down')
  try{
    await wait(async()=>await value('up{job="opensandbox"}')===0,'业务采集中断')
    await wait(async()=>(await last()).every(v=>v===null),'缺样显示未知',15)
  }finally{
    run('./target/debug/opensandbox','exporter-up')
  }
  await wait(healthy,'业务采集恢复')
  console.log('PASS 业务断采时三张看板均显示未知，恢复后真实零值和非零值可辨')
}

// 回环接收器只接受脱敏的三字段载荷。首报至少失败一次，专门的故障阶段持续拒收直至触发重试告警。
const reports=[]
let unavailable=false
const receiver=createServer(async(req,res)=>{
  assert.equal(req.method,'POST')
  assert.equal(req.url,'/opensandbox/oncall')
  const chunks=[]
  for await(const chunk of req) chunks.push(chunk)
  const body=JSON.parse(Buffer.concat(chunks))
  assert.deepEqual(Object.keys(body).sort(),['id','kind','severity'])
  const key=body.id+'.'+body.kind
  assert.equal(req.headers['idempotency-key'],key)
  const status=unavailable||(body.kind==='firing'&&!reports.some(r=>r.key===key))?503:204
  reports.push({...body,key,status})
  res.writeHead(status).end()
})
receiver.listen(Number(env.OPENSANDBOX_ONCALL_PORT),'127.0.0.1')
await once(receiver,'listening')
const details=id=>admin.ui('incidents/'+id)
const records=reason=>admin.ui('incidents?q='+encodeURIComponent(reason))
const delivery=async(id,kind,seconds=30)=>{
  const result=await wait(async()=>{
    const d=await details(id)
    return d.deliveries.some(v=>v.kind===kind&&v.delivered&&v.status===204)&&d
  },kind+' 通知',seconds)
  const attempts=reports.filter(r=>r.id===id&&r.kind===kind)
  assert.equal(attempts.length,result.deliveries.find(v=>v.kind===kind).attempts)
  assert.equal(attempts.filter(r=>r.status===204).length,1)
  if(kind==='firing') assert.equal(attempts[0].status,503)
  assert.ok(attempts.every(v=>v.severity===result.incident.severity))
  return result
}
async function verifyResolved(id,seconds=40){
  const d=await delivery(id,'resolved',seconds)
  assert.equal(d.incident.state,'resolved')
  assert.ok(d.incident.resolved_at>d.incident.first_at)
  assert.equal((await records(d.incident.reason)).filter(v=>v.reason===d.incident.reason).length,1)
  return d
}
// 同时查三端，只有 Prometheus 判定生效、Alertmanager 接收且指纹与平台事件相符才算触发。
async function firing(name,seconds=55){
  const active=await wait(async()=>(await prom('alerts')).alerts
    .find(t=>t.labels.alertname===name&&t.state==='firing'),name+' 规则',seconds)
  const alert=await wait(async()=>(await get(addresses.alertmanager+'/api/v2/alerts'))
    .find(t=>t.labels.alertname===name&&t.status.state==='active'),name+' 告警管理器')
  assert.equal(alert.labels.severity,active.labels.severity)
  const key='prom:'+name+':'+alert.fingerprint
  const item=await wait(async()=>(await records(key)).find(i=>i.state==='open'),name+' 值班事件')
  assert.equal(item.severity,alert.labels.severity)
  assert.equal(item.team,'')
  assert.ok(!(await tenant.ui('incidents?q='+item.id)).length)
  return item.id
}
async function drill(){
  assert.equal((await admin.ui('stack/test',{})).name,'OpenSandboxDeliveryTest')
  const id=await firing('OpenSandboxDeliveryTest')
  await delivery(id,'firing')
  await verifyResolved(id,55)
  assert.equal(await value('opensandbox_alert_test'),0)
  console.log('PASS 控制台演练经真实规则、Alertmanager 指纹和鉴权回调自动恢复')
}

async function overload(box){
  // 建立一个真实长命令及三个读者，占满单实例请求队列。等收到首报后释放读者和任务。
  const sid=box.sandboxID,guest={'e2b-sandbox-id':sid,'x-access-token':box.envdAccessToken}
  const channel='/process.Process/'
  const connect=async(op,process)=>{
    const data=Buffer.from(JSON.stringify({process})),header=Buffer.alloc(5)
    header.writeUInt32BE(data.length,1)
    const response=await fetch(root+channel+op,{method:'POST',redirect:'error',signal:AbortSignal.timeout(90000),
      headers:{...guest,'content-type':'application/connect+json','connect-timeout-ms':'0'},body:Buffer.concat([header,data])})
    assert.equal(response.status,200)
    const reader=response.body.getReader()
    let payload=Buffer.alloc(0)
    while(payload.length<5||payload.length<5+payload.readUInt32BE(1)){
      const part=await reader.read()
      assert.ok(!part.done,'未收到任务启动事件')
      payload=Buffer.concat([payload,part.value])
    }
    return {pid:JSON.parse(payload.subarray(5,5+payload.readUInt32BE(1))).event.start.pid,reader}
  }
  const active=await connect('Start',{cmd:'/bin/bash',args:['-c','exec sleep 75']})
  const readers=await Promise.all([1,2,3].map(()=>connect('Connect',{pid:active.pid})))
  const attempt=()=>tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'true'})
  for(let i=0;i<5;i++) await reject(attempt(),429)
  const queue=(await records(sid)).filter(i=>i.reason==='queue')
  assert.equal(queue.length,1)
  assert.equal(queue[0].hits,5)
  await delivery(queue[0].id,'firing')
  await Promise.all(readers.map(r=>r.reader.cancel()))
  await request(channel+'SendSignal',guest,{process:{pid:active.pid},signal:'SIGNAL_SIGKILL'})
  while(!(await active.reader.read()).done){}
  assert.equal((await attempt()).exitCode,0)
  await verifyResolved(queue[0].id)
  await wait(async()=>await value('sum(opensandbox_requests_window{status="429"})')===5,'近五分钟排队次数')
  const id=await firing('OpenSandboxQueueRejected')
  await delivery(id,'firing')
  await delivery(id,'escalated')
  console.log('PASS 单实例真实队列五次 429 合并为一条事件，解除排队收到恢复，窗口规则首报与升级成功')
  return id
}

async function handoff(id){
  const seat=async operator=>{
    const {ticket}=await request('/admin/tickets',{'x-admin-key':local('admin.key')},{role:'ops',operator})
    const {session}=await request('/ops/login',{'x-opensandbox-ticket':ticket},{})
    return body=>request('/admin/api/incidents/'+id,{'x-opensandbox-session':session},body)
  }
  const [first,second]=await Promise.all([seat('first'),seat('second')])
  const {incident}=await details(id)
  const claim={action:'ack',reason:'排队已解除，观察五分钟窗口',revision:incident.revision}
  await reject(viewer.ui('incidents/'+id,claim),403)
  const owned=await first(claim)
  await reject(second(claim),409)
  const transfer={action:'handoff',revision:owned.revision,reason:'交接确认窗口告警自然消退'}
  await reject(second(transfer),403)
  const open=await first(transfer)
  assert.equal(open.assignee,null)
  const next=await second({...claim,reason:'确认队列正常，继续观察',revision:open.revision})
  const muted=await second({action:'mute',reason:'避免重复升级',seconds:30,revision:next.revision})
  assert.equal(muted.state,'muted')
  const d=await wait(async()=>{
    const d=await details(id)
    return d.incident.state==='acknowledged'&&d
  },'静默到期自动恢复认领',42)
  assert.equal(d.incident.assignee,'operator/ops/second')
  assert.deepEqual(d.changes.map(c=>c.action),['alert.escalated','alert.ack','alert.handoff','alert.ack','alert.mute','alert.expired'])
  assert.deepEqual(d.changes.map(c=>c.actor),['system','operator/ops/first','operator/ops/first','operator/ops/second','operator/ops/second','system'])
  assert.equal(d.changes[2].reason,transfer.reason)
  assert.equal(reports.filter(t=>t.id===id&&t.kind==='escalated').length,1)
  console.log('PASS 两席认领及交班、越权和过期版本拒绝、静默到期、审计责任人和原因')
}

const run=(file,...args)=>{
  const child=spawnSync(file,args,{timeout:70000,stdio:'pipe'})
  assert.equal(child.status,0,args.join(' ')+' 失败')
}
async function outage(){
  // 只终止当前项目专有节点采集器，保留业务 Exporter，以便同时观察心跳、通知失败和排队窗口。
  const pid=monitorPid('node_exporter')
  unavailable=true
  process.kill(pid,'SIGTERM')
  run('./target/debug/opensandbox','worker-down')
  const [worker,node]=await Promise.all([firing('OpenSandboxWorkerStale'),firing('OpenSandboxExporterDown')])
  const stack=await viewer.ui('stack')
  assert.deepEqual(stack.targets.filter(t=>t.health==='down').map(t=>t.job),['node'])
  assert.equal(await value('up{job="opensandbox"}'),1)
  assert.ok(await value('opensandbox_node_heartbeat_age_seconds')>15)
  const retry=await firing('OpenSandboxOncallDeliveryFailed',75)
  assert.ok(await value('opensandbox_oncall_retrying')>=1)
  assert.ok((await details(worker)).deliveries.some(v=>v.status===503&&v.attempts>1&&!v.delivered))
  console.log('PASS Worker 心跳中断、节点采集失联、回调持续 503 均经过真实 Prometheus 规则触发')
  unavailable=false
  await Promise.all([worker,node,retry].map(id=>delivery(id,'firing',85)))
  run('./target/debug/opensandbox','worker-up')
  run('bash','deploy/monitor.sh','up')
  await Promise.all([worker,node,retry].map(id=>verifyResolved(id,55)))
  assert.equal(await value('sum(up)'),4)
  assert.ok(await value('opensandbox_node_heartbeat_age_seconds')<15)
  assert.equal(await value('opensandbox_oncall_retrying'),0)
  console.log('PASS 重试使用相同事件键，恢复 Worker 和采集器后各收到一次恢复，待重试数归零')
}

async function verifyDashboardMigration(){
  // 只切换临时监控的看板配置，沿用同一个 Grafana 数据库，执行器和采集器不访问集群。
  const check=async status=>{
    monitorPid('grafana')
    const headers={authorization:'Basic '+Buffer.from('opensandbox-admin:'+local('grafana.key')).toString('base64')}
    const res=await fetch(grafana+'/api/dashboards/uid/opensandbox-ack',{headers,redirect:'error',signal:AbortSignal.timeout(8000)})
    assert.equal(res.status,status)
  }
  await check(404)
  run('env','OPENSANDBOX_EXECUTOR=kubernetes','bash','deploy/monitor.sh','restart')
  await check(200)
  run('bash','deploy/monitor.sh','restart')
  await check(404)
  console.log('PASS 本机新装无 ACK 看板，启用后可读，切回本机后旧看板已移除')
}

let sid
try{
  await verifyDashboardMigration()
  await verifyTargets()
  const box=await tenant.api('/sandboxes',{timeout:300,metadata:{note:'private-monitor-fixture'}})
  sid=box.sandboxID
  await verifyDashboards(sid)
  const [queue]=await Promise.all([overload(box),drill()])
  await tenant.remove(sid)
  sid=null
  await Promise.all([handoff(queue),outage()])
  if(env.OPENSANDBOX_LONG==='1'){
    await verifyResolved(queue,300)
    assert.equal(await value('sum(opensandbox_requests_window{status="429"}) or vector(0)'),0)
    console.log('PASS 五分钟窗口按实际时间消退，交班后接到唯一恢复通知')
  }
}finally{
  receiver.close()
  if(sid) await tenant.remove(sid)
  await Promise.all([admin.logout(),viewer.logout(),tenant.logout()])
}
