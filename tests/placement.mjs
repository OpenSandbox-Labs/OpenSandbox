// 只在 accept.sh 创建的独立命名空间内修改调度。每次请求使用当前工作目录已验证的 API 实例。
import {assert,client,request,root,until,testReplica} from './runtime.mjs'
import {randomUUID} from 'node:crypto'
import {existsSync,readFileSync} from 'node:fs'
import {chromium} from 'playwright-core'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[0-9a-f]{12}$/)
const tenant=await client(), sibling=await client(), other=await client('other'), admin=await client('admin')
const side=await testReplica()
const capabilities=async(who=tenant)=>(await who.api('/v2/capabilities')).placement
const pool=async()=>(await admin.ui('pools')).find(p=>p.id==='pool-local')
const node=async()=>(await pool()).nodes[0]
const original=await node()
const nodePath='nodes/'+original.id
async function update(body) {
  return admin.ui(nodePath,{revision:(await node()).revision,reason:'能力验收',...body},'PATCH')
}
async function post(path,body,expected,headers={},origin=root) {
  const res=await fetch(origin+path,{method:'POST',headers:{...tenant.login,'content-type':'application/json',...headers},
    redirect:'error',body:JSON.stringify(body),signal:AbortSignal.timeout(60000)})
  const out=await res.json()
  assert.equal(res.status,expected,path+' HTTP '+res.status+' '+(out.reason||''))
  return out
}
async function snapshotUsage(){
  const {sessions,active,cpuCount,memoryMB,diskSizeMB,snapshots,coresPerMinute,concurrency}=await tenant.quota()
  return {sessions,active,cpuCount,memoryMB,diskSizeMB,snapshots,coresPerMinute,concurrency}
}
async function verifyNoCharge(previous){
  await until(async()=> (await tenant.quota()).concurrency===previous.concurrency,'请求并发归还')
  assert.deepEqual(await snapshotUsage(),previous)
}
async function shell(who,sid,code) {
  const r=await who.ui('sandboxes/'+sid+'/tool',{type:'shell',code})
  assert.equal(r.exitCode,0)
  return Buffer.from(r.stdout,'base64').toString().trim()
}

async function inspectBrowser(node,pool){
  const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
  const browser=await chromium.launch({executablePath,headless:true,args:['--disable-background-networking','--disable-extensions','--disable-gpu']})
  try {
    const page=await browser.newPage({viewport:{width:1440,height:900},locale:'zh-CN'})
    page.setDefaultTimeout(10000)
    const faults=[]
    page.on('pageerror',e=>faults.push(e.name))
    await page.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
    const key=readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()
    const {ticket}=await request('/admin/tickets',{'x-admin-key':key},{role:'viewer'})
    await page.goto(root+'/admin/pools?tab=nodes&q='+node.id+'#login='+ticket)
    const button=name=>page.getByRole('button',{name,exact:true})
    await button(node.id).click()
    const details=page.getByRole('dialog').last()
    for(const text of ['镜像缓存','资源等待占比 · 近 10 秒','宿主内核',node.health.placement.profile.architecture])
      await details.getByText(text,{exact:true}).waitFor()
    await details.getByRole('button',{name:'关闭',exact:true}).click()

    await page.goto(root+'/admin/pools?tab=pools&q='+pool.id)
    await button(pool.name).click()
    await details.getByText('gVisor · '+node.health.placement.profile.platform,{exact:true}).waitFor()
    assert.ok(await page.evaluate(()=>document.body.scrollWidth<=window.innerWidth))
    assert.deepEqual(faults,[])
  } finally {
    await browser.close()
  }
}

const created=new Set()
let probe,shot
try {
  const {requirements,limits,pools,hostRequirements}=await capabilities()
  for(const feature of ['xfs','projectQuota'])assert.ok(hostRequirements.kernelFeatures.includes(feature))
  const local=pools.find(p=>p.poolID==='pool-local')
  const health=original.health.placement
  assert.equal(local.execution,'local')
  assert.equal(local.available,true)
  assert.deepEqual(local.profile,health.profile)
  assert.equal(health.profile.os,'linux')
  assert.equal(health.profile.architecture,process.arch==='x64'?'x86_64':'aarch64')
  assert.equal(health.profile.region,process.env.OPENSANDBOX_REGION||'local')
  assert.equal(health.profile.runtime,'gvisor')
  assert.ok(health.ready && health.runnerReady && health.imageCached && health.hostKernel)
  assert.ok(health.images.includes(original.image))
  const optional=async()=> (await tenant.ui('market')).map(t=>t.id)
    .filter(id=>['java','go','browser','desktop'].includes(id)).sort()
  const tools=[...health.tools,...(original.health.desktopImage?['desktop']:[])].sort()
  assert.deepEqual(await optional(),tools)
  for(const k of ['cpu','memory','io']){
    const v=health.pressurePercent10s[k]
    assert.ok(v===null || (v>=0 && v<=100))
  }
  assert.equal(requirements.gpuCount,0)
  assert.equal(requirements.kvm,false)
  assert.equal(limits.perSandbox,4)
  assert.equal(limits.perSandbox,requirements.concurrency)
  assert.deepEqual((await tenant.api('/capabilities')).placement.requirements,requirements)
  for(const secret of ['endpoint','credential','hostKernel','pressurePercent10s','memoryAvailable','accounts',original.image])
    assert.ok(!JSON.stringify(pools).includes(secret))
  console.log('PASS 实际节点能力、设备与地域、授权池投影、内部压力和镜像状态')

  const before=await snapshotUsage()
  const retry={'idempotency-key':randomUUID(),prefer:'respond-async'}
  const unsupported={os:'windows',architecture:requirements.architecture==='x86_64'?'aarch64':'x86_64',
    region:'not-'+requirements.region,backend:'other',runtime:'docker',platform:'kvm',kvm:true,
    gpu:true,gpuCount:1,desktop:true,privileged:true,nestedDocker:true,concurrency:5}
  for(const [k,v] of Object.entries(unsupported)){
    const reply=await post('/sandboxes',{[k]:v},400)
    assert.equal(reply.reason,'unsupported')
    assert.equal(reply.metric,k)
  }
  const asyncError=await post('/v2/sandboxes',{gpuCount:2},400,retry,side)
  assert.equal(asyncError.metric,'gpuCount')
  await post('/sandboxes',{poolID:{}},400)
  const adjust=value=>tenant.ui('teams/demo/quota',{limits:{commandConcurrency:value}},'PATCH')
  await adjust(2)
  assert.equal((await capabilities()).requirements.concurrency,2)
  assert.equal((await post('/sandboxes',{concurrency:3},400)).metric,'concurrency')
  await adjust(null)
  probe=(await admin.ui('pools',{kind:'docker',name:'只读发现'})).id
  const discovery=(await capabilities()).pools.find(p=>p.poolID===probe)
  assert.ok(discovery.connected && !discovery.available && discovery.profile===null)
  assert.equal(discovery.execution,'probe_only')
  assert.match((await post('/sandboxes',{poolID:probe},503)).message,/仅探测/)
  await admin.ui('pools/'+probe,{accounts:['acct-other'],reason:'限制可见范围'},'PATCH')
  assert.ok(!(await capabilities()).pools.some(p=>p.poolID===probe))
  assert.ok((await capabilities(other)).pools.some(p=>p.poolID===probe))
  const hidden=await post('/sandboxes',{poolID:probe},503)
  const absent=await post('/sandboxes',{poolID:'missing-123'},503)
  assert.deepEqual(hidden,absent)
  await verifyNoCharge(before)
  assert.equal((await tenant.api('/sandboxes')).length,0)
  assert.equal((await tenant.ui('events?action=scheduled')).length,0)
  console.log('PASS 同步和异步拒绝、工作区命令并发、仅探测池、越权和不存在同响应，未创建实例或消耗额度')

  // 不支持的异步请求不能占用幂等键。另一副本继续使用同一个键提交有效规格。
  const body={...requirements,poolID:local.poolID,timeout:240,idleSeconds:180}
  const start=await post('/sandboxes',body,202,retry)
  const sid=start.sandboxID
  created.add(sid)
  await until(async()=> (await tenant.api('/operations/'+start.operationID)).status==='succeeded','指定能力异步创建')
  const machine=await shell(tenant,sid,'echo shared > shared.txt; uname -s -m')
  assert.equal(machine,'Linux '+requirements.architecture)
  assert.equal(await shell(sibling,sid,'cat shared.txt'),'shared')
  await assert.rejects(other.api('/sandboxes/'+sid),e=>e.status===404)
  const quota=await snapshotUsage()
  assert.equal((await post('/sandboxes/'+sid+'/fork',{count:1,kvm:true},400)).metric,'kvm')
  await verifyNoCharge(quota)
  shot=await tenant.api('/sandboxes/'+sid+'/snapshots',{retentionSeconds:240})
  const saved=await snapshotUsage()
  assert.equal((await post('/sandboxes',{templateID:shot.id,poolID:probe},400)).metric,'poolID')
  await verifyNoCharge(saved)
  const clone=await tenant.api('/sandboxes',{templateID:shot.id,...body})
  created.add(clone.sandboxID)
  assert.equal(await shell(tenant,clone.sandboxID,'cat shared.txt'),'shared')
  await tenant.remove(clone.sandboxID)
  created.delete(clone.sandboxID)
  console.log('PASS 同键跨副本重试、客体 uname、同工作区多调用方、跨租户拒绝、快照归属与分叉前置校验')

  await update({limits:{active:0}})
  assert.equal((await pool()).admission,'saturated')
  const limited=await snapshotUsage()
  assert.equal((await post('/sandboxes',body,503)).metric,'active')
  await verifyNoCharge(limited)
  await update({mode:'paused',limits:original.limits})
  assert.deepEqual(await optional(),[])
  assert.equal((await capabilities()).pools.find(p=>p.poolID===local.poolID).admission,'paused')
  assert.match((await post('/sandboxes',body,503)).message,/停止调度/)
  assert.equal(await shell(tenant,sid,'cat shared.txt'),'shared')
  const result=await admin.ui(nodePath+'/drain',{confirm:original.id,revision:(await node()).revision,reason:'停调排空演练'})
  assert.ok(result.paused.includes(sid))
  assert.equal((await tenant.api('/sandboxes/'+sid)).state,'paused')
  const drained=await snapshotUsage()
  await post('/sandboxes/'+sid+'/connect',{},503)
  await verifyNoCharge(drained)
  await update({mode:'ready'})
  assert.deepEqual(await optional(),tools)
  assert.equal((await pool()).admission,'ready')
  await tenant.api('/sandboxes/'+sid+'/connect',{})
  assert.equal(await shell(sibling,sid,'cat shared.txt'),'shared')
  console.log('PASS 零容量阻断新增、停调保留作业、排空阻断唤醒、恢复接单和状态延续')
  await inspectBrowser(original,await pool())
  console.log('PASS 管理员执行节点与池详情、桌面只读诊断')
} finally {
  const latest=await node()
  if(latest.mode!==original.mode || latest.limits.active!==original.limits.active)
    await update({mode:original.mode,limits:original.limits})
  for(const sid of created) await tenant.remove(sid)
  if(shot) await tenant.api('/snapshots/'+shot.id,undefined,'DELETE')
  if(probe) await admin.ui('pools/'+probe,{reason:'结束验收'},'DELETE')
  await Promise.all([admin.logout(),other.logout(),sibling.logout(),tenant.logout()])
}
