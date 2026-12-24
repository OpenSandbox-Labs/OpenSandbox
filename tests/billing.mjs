// 只对隔离验收服务操作。复算只使用原始时点、容量和单价，不把服务端返回的小计当作期望值。
import { client,request,root,assert,until,save } from './runtime.mjs'
import { randomBytes } from 'node:crypto'
import { existsSync,readFileSync,writeFileSync } from 'node:fs'
import { chromium } from 'playwright-core'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client('other'), foreign=await client(), viewer=await client('viewer')
const {api,ui}=owner
const token=randomBytes(6).toString('hex')
const reject=(job,status)=>assert.rejects(job,e=>e.status===status)
const near=(a,b)=>assert.ok(Math.abs(a-b)<1e-8*Math.max(1,Math.abs(a)),a+' ≠ '+b)
const start=(await ui('billing?range=3600')).to
const bill=(q={})=>ui('billing?'+new URLSearchParams({start,...q}))
const setBudget=body=>ui('billing/budget',body,'PUT')
const units=['seconds','cpuSeconds','memoryGiBSeconds','diskGiBSeconds','pausedGiBSeconds','snapshotGiBSeconds','volumeGiBSeconds','estimatedCny']
function check(d) {
  const totals=Object.fromEntries(units.map(k=>[k,0]))
  assert.equal(d.prices.version,'sample-v1')
  assert.equal(d.prices.currency,'CNY')
  assert.equal(d.coverage.networkBytes,null)
  assert.equal(d.coverage.estimateOnly,true)
  for(const r of d.details){
    const sec=r.to-r.from
    assert.ok(r.from>=d.from&&r.to<=d.to&&sec>0)
    near(sec,r.seconds)
    const gb=r.bytes/(1024**3), p=d.prices
    if(r.cpuCount){
      totals.seconds+=sec
      totals.cpuSeconds+=sec*r.cpuCount
      totals.memoryGiBSeconds+=sec*r.memoryMB/1024
      totals.diskGiBSeconds+=sec*r.diskSizeMB/1024
    }else{
      assert.ok(['paused','volume','snapshot'].includes(r.kind))
      totals[r.kind+'GiBSeconds']+=gb*sec
    }
    const cost=(r.cpuCount*p.cpu+(r.memoryMB*p.memory+r.diskSizeMB*p.disk)/1024+gb*(p[r.kind]||0))*sec/3600
    near(cost,r.estimatedCny)
    totals.estimatedCny+=cost
  }
  for(const k of units){
    near(totals[k],d.usage[k])
    for(const group of [d.workspaces,d.daily,[...Object.values(d.instances),d.independent]]){
      near(Object.values(group).reduce((sum,v)=>sum+v[k],0),d.usage[k])
    }
  }
}
async function verifyUI(sid){
  const exe=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
  const browser=await chromium.launch({executablePath:exe,headless:true,args:['--disable-background-networking','--disable-sync','--disable-extensions']})
  try {
    const p=await browser.newPage({viewport:{width:1440,height:900},locale:'zh-CN',timezoneId:'Asia/Shanghai'})
    const errors=[]
    p.on('pageerror',e=>errors.push(e.name))
    p.setDefaultTimeout(12000)
    await p.route('**/*',r=>{
      const url=new URL(r.request().url())
      return url.origin===root||['data:','blob:'].includes(url.protocol)?r.continue():r.abort()
    })
    const button=(name,parent=p)=>parent.getByRole('button',{name,exact:true})
    const dialog=p.getByRole('dialog')
    const {ticket}=await api('/ops/tickets',{})
    await p.goto(root+'/sandbox/overview?tab=cost#login='+ticket)
    await button('调整预算').click()
    await dialog.getByLabel('月预算（元）').fill('100000')
    await button('取消',dialog).click()
    await button('调整预算').click()
    assert.ok(Number(await dialog.getByLabel('月预算（元）').inputValue())<1)
    await dialog.getByLabel('月预算（元）').fill('100000')
    await button('保存',dialog).click()
    await dialog.waitFor({state:'hidden'})
    await p.getByText(/100,000/).first().waitFor()
    await button('筛选用量').click()
    await dialog.getByLabel('沙箱 ID').fill(sid)
    await button('应用',dialog).click()
    await button('分段明细').click()
    await button(sid).first().click()
    await dialog.getByText('计量分段').waitFor()
    await p.keyboard.press('Escape')
    await button('清除筛选').waitFor()
    const [download]=await Promise.all([p.waitForEvent('download'),button('导出明细').click()])
    const exported=JSON.parse(readFileSync(await download.path(),'utf8'))
    check(exported)
    assert.ok(exported.details.length>=4&&exported.details.every(r=>r.sid===sid))

    await button('筛选用量').click()
    assert.equal(await dialog.getByLabel('沙箱 ID').inputValue(),sid)
    await button('取消',dialog).click()
    assert.ok(await p.locator('main').evaluate(el=>el.scrollWidth<=el.clientWidth))
    assert.deepEqual(errors,[])
  } finally {await browser.close()}
}
let sid,vol,snap
try{
  await reject(ui('billing?start=NaN'),400)
  await reject(ui('billing?range=3000000'),400)
  await reject(ui('billing?team=demo'),404)
  await reject(ui('billing?account=acct-demo'),404)
  await reject(setBudget({team:'demo',amount:10}),404)
  await reject(ui('billing/budget?team=demo',{amount:10},'PUT'),404)
  await reject(setBudget({amount:1,threshold:120}),400)
  await reject(request('/console/billing',{...foreign.login,'x-opensandbox-team':'other'}),404)
  await reject(viewer.ui('billing?tag=x=y'),403)
  const attempts=await Promise.allSettled([1,2].map(()=>setBudget({amount:0.000001,threshold:80,revision:0})))
  assert.equal(attempts.filter(r=>r.status==='fulfilled').length,1)
  assert.equal(attempts.find(r=>r.status==='rejected').reason.status,409)
  vol=await ui('volumes',{name:'meter-'+token,sizeMB:64})
  const body={templateID:'base',cpuCount:1,memoryMB:256,diskSizeMB:64,idleSeconds:180,
    metadata:{batch:token},volumeMounts:[{name:vol.id,path:'/mnt/meter'}]}
  const create=()=>api('/sandboxes',body,'POST',{'idempotency-key':token})
  sid=(await create()).sandboxID
  assert.equal((await create()).sandboxID,sid)
  const path='/sandboxes/'+sid
  const resize=target=>api(path+'/resources',target,'PATCH')
  const shell=code=>ui('sandboxes/'+sid+'/tool',{type:'shell',code})
  assert.equal((await shell('head -c 18874368 /dev/zero > data && cp data /mnt/meter/data')).exitCode,0)
  assert.equal((await bill({tag:'batch='+token})).details.filter(r=>r.kind==='running').length,1)
  assert.equal((await bill({template:'wrong'})).details.length,0)
  assert.equal((await foreign.ui('billing?sid='+sid)).details.length,0)
  assert.equal((await foreign.ui('billing?resource='+vol.id)).details.length,0)
  const changed=await resize({cpuCount:1.5,memoryMB:512,diskSizeMB:128})
  assert.equal(changed.actual.memoryMB,512)
  await reject(resize({diskSizeMB:16}),409)
  assert.equal((await api(path)).diskSizeMB,128)
  assert.equal((await ui('volumes/'+vol.id,{sizeMB:96},'PATCH')).sizeMB,96)
  await reject(ui('volumes/'+vol.id,{sizeMB:16},'PATCH'),409)
  assert.equal((await ui('volumes')).find(v=>v.id===vol.id).sizeMB,96)
  await until(async()=> (await bill({sid})).samples.peakMemoryBytes>0,'采样')
  await api(path+'/pause',{})
  const paused=await api(path)
  assert.ok(paused.snapshotBytes>0&&paused.state==='paused')
  const first=await bill({sid})
  await reject(api(path+'/pause',{}),409)
  await resize({cpuCount:0.75})
  snap=await api(path+'/snapshots',{name:'meter-'+token})
  const held=await bill({sid})
  near(first.usage.cpuSeconds,held.usage.cpuSeconds)
  assert.ok(held.usage.pausedGiBSeconds>first.usage.pausedGiBSeconds)
  assert.ok(held.usage.snapshotGiBSeconds>0)
  assert.equal((await bill({sid,start:first.to,end:held.to})).usage.cpuSeconds,0)
  await api(path+'/resume',{})
  await api(path+'/connect',{})
  assert.equal((await shell('test -s data && test -s /mnt/meter/data')).exitCode,0)
  // 记录首次删除的结果，清理阶段的补偿不能掩盖原始回执。只保留错误分类及计数。
  const env=process.env,dir=env.OPENSANDBOX_STATE+'/runs/'+env.OPENSANDBOX_NAMESPACE
  const split=env.OPENSANDBOX_TEST_ADMISSION==='billing'
  if(split)writeFileSync(dir+'/split-tail','')
  const releasedAt=performance.now()
  const deletion=await fetch(root+path,{method:'DELETE',headers:{'x-api-key':owner.opts.apiKey},
    redirect:'error',signal:AbortSignal.timeout(240000)})
  const fault=deletion.ok?null:await deletion.json()
  const elapsedMs=Math.round(performance.now()-releasedAt)
  const receipt=(await ui('governance?sid='+sid)).receipts[0]
  const log=dir+'/worker-'+env.OPENSANDBOX_WORKER_PORT+'.log'
  const worker=existsSync(log)?readFileSync(log,'utf8'):''
  const release={elapsedMs,splitTail:existsSync(dir+'/split-sent'),status:deletion.status,reason:fault?.reason,phase:receipt?.phase,
    attempts:receipt?.attempts,streamRestarts:worker.split('卷流提前结束').length-1,
    runtimeFaults:worker.split('\n').filter(l=>l.includes('session cleanup pending')).map(l=>l.replace(/\x1b\[[0-9;]*m/g,'').match(/reason="?([a-z_]{1,42})/)?.[1]||'unknown')}
  save('billing-release',release)
  console.log('计量回收',JSON.stringify(release))
  assert.equal(release.splitTail,split)
  assert.equal(deletion.status,204,'首次删除返回错误')
  assert.equal(receipt?.attempts,1)
  assert.equal(receipt?.phase,'done')
  await ui('snapshots/'+snap.id,undefined,'DELETE')
  await ui('volumes/'+vol.id,undefined,'DELETE')
  const final=await bill(), one=await bill({sid})
  check(final);check(one)
  assert.ok(final.details.every(r=>r.team==='other'&&r.until!==null))
  assert.ok(!JSON.stringify(final).includes(token))
  assert.ok(final.budget.reached)
  near(final.budget.spent,one.budget.spent)
  const monthly=await ui("billing?range=month")
  near(monthly.usage.estimatedCny,monthly.budget.spent)
  const part=kind=>final.details.filter(r=>r.kind===kind)
  assert.deepEqual(part('volume').map(r=>r.bytes/1048576),[64,96])
  assert.equal(part('paused').length,1)
  assert.equal(part('paused')[0].bytes,paused.snapshotBytes)
  assert.equal(part('snapshot')[0].bytes,snap.size)
  const active=part('running')
  assert.deepEqual(active.map(r=>r.cpuCount),[1,1.5,1.5,0.75])
  assert.deepEqual(active.map(r=>r.diskSizeMB),[64,128,128,128])
  assert.equal(active[2].until,part('paused')[0].since)
  assert.equal(part('paused')[0].until,active[3].since)
  const monitor=await ui('monitor?sid='+sid+'&start='+start+'&end='+final.to)
  for(const k of Object.keys(monitor.usage))near(monitor.usage[k],one.usage[k])
  const mid=(active[0].from+active[0].to)/2
  const left=await bill({end:mid}),right=await bill({start:mid,end:final.to})
  for(const k of units)near(left.usage[k]+right.usage[k],final.usage[k])
  const admin=await viewer.ui('billing?account=acct-other&start='+start+'&end='+final.to)
  check(admin)
  assert.deepEqual(admin.details,final.details)
  await reject(api(path),404)
  assert.ok(!(await ui('volumes')).some(v=>v.id===vol.id))
  assert.ok(!(await ui('snapshots')).some(v=>v.id===snap.id))
  assert.deepEqual((await bill()).usage,final.usage)
  console.log('PASS 计量 · 幂等创建、变配与双盘拒绝回滚、暂停、快照、恢复、删除、时间裁剪、工作区隔离及金额独立复算')
  const incident=async state=>(await ui('incidents')).find(i=>i.reason==='monthly_budget'&&i.state===state)
  await until(()=>incident('open'),'消费预算提醒')
  await verifyUI(sid)
  await until(()=>incident('resolved'),'消费预算提醒恢复')
  await setBudget({amount:0,revision:2})
  assert.equal((await bill()).budget.reached,false)
  console.log('PASS 预算 · 并发版本保护、告警触发及恢复、桌面筛选、取消、保存、导出回读')
  sid=vol=snap=null
} finally {
  if(sid)await owner.remove(sid)
  if(snap)await request('/console/snapshots/'+snap.id,owner.login,undefined,'DELETE',[404])
  if(vol)await request('/console/volumes/'+vol.id,owner.login,undefined,'DELETE',[404])
  await Promise.all([owner.logout(),foreign.logout(),viewer.logout()])
}
