// node tests/ack-monitor.mjs 检查当前 Exporter。带参数 failure 时仅验证隔离测试进程预先制造的四项查询失败。
import assert from 'node:assert/strict'
import {readFileSync,statSync} from 'node:fs'
import {setTimeout as sleep} from 'node:timers/promises'

const env=process.env,cluster=env.OPENSANDBOX_EXECUTOR==='kubernetes',failure=process.argv[2]==='failure'
assert.ok(!failure||cluster)
const origin=port=>{
  assert.match(port||'',/^\d{1,5}$/)
  return 'http://127.0.0.1:'+port
}
const exporter=origin(env.OPENSANDBOX_EXPORTER_PORT)
const prom=env.OPENSANDBOX_PROMETHEUS_PORT&&origin(env.OPENSANDBOX_PROMETHEUS_PORT)
const grafana=env.OPENSANDBOX_GRAFANA_PORT&&origin(env.OPENSANDBOX_GRAFANA_PORT)
async function wait(fn,label,seconds=35){
  const end=Date.now()+seconds*1000
  do{
    const result=await fn()
    if(result)return result
    await sleep(1000)
  }while(Date.now()<end)
  throw new Error(label+' 超时')
}
async function snapshot(){
  const res=await fetch(exporter+'/metrics',{redirect:'error',signal:AbortSignal.timeout(4000)})
  assert.ok(res.ok)
  const rows=(await res.text()).split('\n').filter(v=>v.startsWith('opensandbox_ack_'))
  // 只接受已定义的有限标签和值，失败日志不打印原始读数或未知标签。
  const values=new Map()
  const labels={source:['nodes','pods','nodeMetrics','podMetrics'],runtime:['all','gvisor'],
    state:['total','ready','schedulable','missing','running','pending','failed'],
    kind:['allocatable','usage','requests','limits'],resource:['cpu','memory']}
  for(const row of rows){
    const parts=/^(opensandbox_ack_[a-z_]+)(?:\{([^}]+)\})? ([\d.e+-]+)$/.exec(row)
    assert.ok(parts,'指标格式错误')
    const [,name,tags,value]=parts
    assert.ok(/^opensandbox_ack_(enabled|query_success|nodes|pods|pod_restarts|(node|pod)_(cpu_cores|memory_bytes|utilization_ratio))$/.test(name))
    if(tags)for(const tag of tags.split(',')){
      const pair=/^([a-z]+)="([a-zA-Z]+)"$/.exec(tag)
      assert.ok(pair&&labels[pair[1]]?.includes(pair[2]),'出现未授权标签')
    }
    assert.ok(Number.isFinite(+value)&&+value>=0)
    values.set(row.split(' ')[0],+value)
  }
  assert.ok(rows.length===values.size&&rows.length<=53,'出现重复或高基数指标')
  assert.equal(values.get('opensandbox_ack_enabled'),Number(cluster))
  return values
}
const metrics=await wait(async()=>{
  const next=await snapshot()
  return (!cluster||next.size>1)&&next
},'ACK 首次采集')
if(!cluster){
  assert.equal(metrics.size,1)
  console.log('PASS 本机执行器只发布 ACK 未启用状态')
}else{
  for(const source of ['nodes','pods','nodeMetrics','podMetrics'])
    assert.equal(metrics.get('opensandbox_ack_query_success{source="'+source+'"}'),Number(!failure))
  if(failure){
    assert.equal(metrics.size,5)
    console.log('PASS 四项查询失败均显式上报，未发布错误的零容量或零实耗')
  }else{
    const count=(scope,runtime,state)=>metrics.get('opensandbox_ack_'+scope+'{runtime="'+runtime+'",state="'+state+'"}')
    for(const runtime of ['all','gvisor']){
      const nodes=state=>count('nodes',runtime,state),pods=state=>count('pods',runtime,state)
      assert.ok(nodes('total')>=nodes('ready')&&nodes('ready')>=nodes('schedulable')&&nodes('schedulable')>0)
      assert.ok(pods('total')>=pods('running')+pods('pending')+pods('failed'))
      assert.ok(metrics.get('opensandbox_ack_pod_restarts{runtime="'+runtime+'"}')>=0)
      for(const [resource,unit] of [['cpu','cpu_cores'],['memory','memory_bytes']]){
        const amount=(scope,kind)=>metrics.get('opensandbox_ack_'+scope+'_'+unit+'{runtime="'+runtime+'",kind="'+kind+'"}')
        const ratio=metrics.get('opensandbox_ack_node_utilization_ratio{runtime="'+runtime+'",resource="'+resource+'"}')
        assert.ok(amount('node','allocatable')>0)
        if(!nodes('missing'))assert.equal(ratio,amount('node','usage')/amount('node','allocatable'))
        assert.ok(amount('pod','requests')>=0&&amount('pod','limits')>=amount('pod','requests'))
        if(!pods('missing'))assert.ok(amount('pod','usage')>=0)
      }
    }
    for(const scope of ['nodes','pods'])assert.ok(count(scope,'all','total')>=count(scope,'gvisor','total'))
    console.log('PASS 全群及 gVisor 分池、节点就绪、沙箱请求和上限、实耗、水位、重启及固定标签',
      '节点',count('nodes','all','total'),'专用节点',count('nodes','gvisor','total'),'沙箱 Pod',count('pods','all','total'))
  }
}
async function json(url,headers={},body){
  const res=await fetch(url,{redirect:'error',signal:AbortSignal.timeout(8000),headers:{'content-type':'application/json',...headers},
    method:body?'POST':'GET',body:body&&JSON.stringify(body)})
  assert.ok(res.ok,new URL(url).pathname+' HTTP '+res.status)
  return res.json()
}
if(prom){
  const query=async expr=>(await json(prom+'/api/v1/query?query='+encodeURIComponent(expr))).data.result
  await wait(async()=> (await query('opensandbox_ack_enabled == '+Number(cluster))).length,'Prometheus 获取后端状态')
  const rules=(await json(prom+'/api/v1/rules')).data.groups.flatMap(g=>g.rules).filter(r=>r.name.startsWith('OpenSandboxAck'))
  assert.equal(rules.length,6)
  assert.ok(rules.every(r=>r.health!=='err'))
  if(!cluster)assert.equal((await query('ALERTS{alertname=~"OpenSandboxAck.*"}')).length,0)
  else{
    await wait(async()=> (await query('opensandbox_ack_query_success == '+Number(!failure))).length===4,'Prometheus 四项来源')
    await wait(async()=> Boolean((await query('ALERTS{alertname="OpenSandboxAckQueryFailed",alertstate="firing"}')).length)===failure,
      'ACK 采集异常触发或恢复',75)
  }
  console.log('PASS Prometheus 查询与六条 ACK 告警规则',failure?'已触发采集异常':'无采集异常')
}
if(grafana&&cluster&&!failure){
  // 只允许把本次验收生成的 Grafana 口令交给同一测试目录下的进程。
  const state=env.OPENSANDBOX_STATE
  assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
  assert.ok(statSync(state+'/runs/'+env.OPENSANDBOX_NAMESPACE).isDirectory())
  const local=file=>readFileSync(state+'/'+file,'utf8').trim()
  const pid=Number(local('grafana.pid')),home=local('monitor-home')
  const exe=statSync('/proc/'+pid+'/exe'),expected=statSync(home+'/bin/grafana')
  assert.ok(exe.dev===expected.dev&&exe.ino===expected.ino)
  assert.ok(readFileSync(home+'/config/grafana.ini','utf8').split('\n').includes('http_port = '+env.OPENSANDBOX_GRAFANA_PORT))
  const auth={authorization:'Basic '+Buffer.from('opensandbox-admin:'+local('grafana.key')).toString('base64')}
  const {dashboard}=await json(grafana+'/api/dashboards/uid/opensandbox-ack',auth)
  assert.equal(dashboard.panels.length,12)
  const queries=dashboard.panels.flatMap(p=>p.targets).map(({expr},i)=>({
    expr,refId:String.fromCharCode(65+i),datasource:{type:'prometheus',uid:'opensandbox-prom'},instant:true,range:false,
    intervalMs:5000,maxDataPoints:300}))
  const now=Date.now()
  const {results}=await json(grafana+'/api/ds/query',auth,{queries,from:String(now-60000),to:String(now)})
  for(const q of queries)assert.equal(results[q.refId].status,200)
  assert.ok(results.A.frames[0].data.values[1][0]>0)
  console.log('PASS Grafana ACK 看板 12 个面板和',queries.length,'条实时查询')
}
