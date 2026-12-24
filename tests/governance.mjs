// 独立验收空间中直查工作盘、进程和检查点，避免只对照 API 自己产生的回执。
import {createHash,randomBytes} from 'node:crypto'
import {existsSync,mkdirSync,readFileSync,unlinkSync,writeFileSync} from 'node:fs'
import {join} from 'node:path'
import {chromium} from 'playwright-core'
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,request,root,testReplica,until} from './runtime.mjs'

const ns=process.env.OPENSANDBOX_NAMESPACE
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const replica=await testReplica(), me=await client(), other=await client('other')
const admin=await client('admin'), viewer=await client('viewer')
const suffix=randomBytes(5).toString('hex'), marker='private-'+randomBytes(18).toString('hex')
const dir=join(process.env.OPENSANDBOX_STATE,'runs',ns,'worker',process.env.OPENSANDBOX_NODE||'node-local')
const pathOf=sid=>join(dir,sid)
const report=sid=>'governance?sid='+sid
const receipt=async sid=>(await me.ui(report(sid))).receipts[0]
const fails=(r,status)=>assert.rejects(r,e=>e.status===status)
// 用已登录身份检查旧路由，避免把鉴权失败当成接口下线。
for(const path of ['egress','egress/grants','egress/oauth/finish']){
  await fails(me.ui(path,path==='egress'?undefined:{}),404)
}
await fails(admin.ui('egress'),404)
await fails(admin.ui('egress/targets',{}),404)
const live=sid=>{
  const file=join('/sys/fs/cgroup',sid,'cgroup.events')
  return existsSync(file)&&readFileSync(file,'utf8').includes('populated 1')
}
const redacted=data=>{
  const text=JSON.stringify(data)
  for(const secret of [marker,'TEST_TOKEN','/home/user/',dir,me.opts.apiKey])assert.ok(!text.includes(secret),'治理或审计记录泄露敏感数据')
}
async function http(path,headers={},options={}){
  const url=new URL(path,replica)
  assert.equal(url.origin,replica)
  return fetch(url,{...options,headers,redirect:'error',signal:AbortSignal.timeout(15000)})
}
const volume=await me.ui('volumes',{name:'retained-'+suffix,sizeMB:32})
const {sandboxID:sid}=await me.api('/sandboxes',{idleSeconds:240,volumeMounts:[{name:volume.id,path:'/mnt/shared'}],
  envVars:{TEST_TOKEN:marker},metadata:{name:marker},autoResume:true})
const box=await Sandbox.connect(sid,me.opts)
const base='/sandboxes/'+sid, path='/home/user/'+marker, headers={'x-api-key':me.opts.apiKey}
await fails(admin.ui('egress/blocks/'+sid,{}),404)
for(const prefix of ['','/v2'])await fails(me.api(prefix+base+'/egress',{}),404)
console.log('PASS 已登录租户、管理员和实例调用方均无法访问旧工具授权接口')
const js=async code=>(await box.runCode(code,{language:'javascript'})).text
await box.commands.run('printf %s "$TEST_TOKEN" >"$TEST_TOKEN"; printf %s "$TEST_TOKEN" >/mnt/shared/proof')
assert.equal(await js('let upper = 41; upper + 1'),'42')
const bg=await me.ui('sandboxes/'+sid+'/tool',{type:'background',code:'echo "$TEST_TOKEN"; sleep 240'})
const snap=await box.createSnapshot({name:'retained-'+suffix+':v1',mode:'filesystem'})
const link=await me.api(base+'/file-links',{method:'GET',path})
const delivery=await me.api(base+'/artifacts',{path})
const chunk=await me.api(base+'/file-uploads',{path:path+'-draft',size:marker.length,sha256:createHash('sha256').update(marker).digest('hex')})
const upload=base+'/file-uploads/'+chunk.id
assert.equal((await http(upload+'?offset=0',headers,{method:'PUT',body:marker})).status,200)
const baseline=await me.api(base+'/files/changes?path=/home/user')
assert.ok(baseline.cursor)
const {plan}=await me.ui(report(sid))
redacted(plan)
assert.ok(!Object.hasOwn(plan.scope,'egress'))
assert.ok(plan.autoResume&&plan.leaseUntil>Date.now()/1000&&plan.hasEnvironment)
for(const key of ['volumes','snapshots','uploads','deliveries','links'])assert.equal(plan.scope[key],1,key)
await fails(other.ui(report(sid)),404)
await me.api(base+'/pause',{})
assert.ok(existsSync(join(pathOf(sid),'snapshot'))&&!live(sid))
const paused=(await me.ui(report(sid))).plan
assert.ok(paused.expiresAt>Date.now()/1000&&paused.state==='paused'&&!paused.diskOnly)
assert.equal((await me.api(base)).state,'paused')
await me.api(base+'/connect',{})
assert.equal(await js('upper + 1'),'42')
assert.ok(live(sid)&&(await me.api(base+'/commands/'+bg.pid+'/logs')).running)
assert.equal(await (await http(link.relativeUrl)).text(),marker)
// 释放与另一副本轮询重叠时，要么仍有计划，要么已经能查到工单。
const [,during]=await Promise.all([me.remove(sid),http('/console/'+report(sid),me.login)])
assert.equal(during.status,200)
const boundary=await during.json()
assert.ok(boundary.plan?.sandboxID===sid||boundary.receipts[0]?.sandboxID===sid)
const done=await receipt(sid)
assert.ok(done.id.startsWith('erase-')&&done.completedAt>=done.startedAt&&done.phase==='done')
assert.equal(done.expiresAt-done.completedAt,90*86400)
assert.deepEqual(done.scope,plan.scope)
assert.equal(done.cause,'delete')
assert.ok(!existsSync(pathOf(sid))&&!live(sid))
const result=await (await http('/console/'+report(sid),me.login)).json()
assert.deepEqual(result.receipts,[done])
assert.equal(result.plan,null)
assert.deepEqual((await admin.ui('governance?ticket='+done.id)).receipts,[done])
await fails(other.ui('governance?ticket='+done.id),404)
await fails(other.ui(report(sid)),404)
assert.equal((await other.ui('governance')).receipts.length,0)
await fails(me.api(base+'/connect',{}),404)
await fails(me.api(upload),404)
await fails(me.api(base+'/commands/'+bg.pid+'/logs'),404)
await fails(request('/health',{'x-access-token':box.envdAccessToken,'e2b-sandbox-id':sid}),404)
assert.equal((await http(link.relativeUrl)).status,404)
redacted([result,await admin.ui('events?q='+sid),await admin.ui('requests?q='+sid),await admin.ui('audit?q='+sid)])
console.log('PASS 双副本读取同一回执，暂停查询无唤醒，内存与后台命令恢复后释放，文件入口失效，跨租户拒绝')

assert.equal(await(await http('/artifacts/'+delivery.id,headers)).text(),marker)
assert.equal((await http('/artifacts/'+delivery.id,{'x-api-key':other.opts.apiKey})).status,404)
const copy=await Sandbox.create(snap.snapshotId,me.opts)
assert.equal(await copy.files.read(path),marker)
assert.equal(await copy.files.read('/mnt/shared/proof'),marker)
await me.remove(copy.sandboxId)
await me.api('/artifacts/'+delivery.id,undefined,'DELETE')
await Sandbox.deleteSnapshot(snap.snapshotId,me.opts)
await me.ui('volumes/'+volume.id,undefined,'DELETE')
assert.deepEqual(await receipt(sid),done)
console.log('PASS 独立卷、快照和交付物可分别读回及删除，原工单不随资源变化而改写')

// 仅给本次实例创建非空卸载锚点。引擎必须拒绝递归删除可能仍持有共享卷的目录。
async function pending(expire=false){
  const row=await me.api('/sandboxes',{idleSeconds:240,metadata:{name:'reclaim-'+suffix},...(expire?{maxLifetimeSeconds:4}:{})})
  const id=row.sandboxID
  assert.match(id,/^[a-z0-9-]+$/)
  assert.ok(live(id)&&existsSync(pathOf(id)))
  const temp=await me.ui('sandboxes/'+id+'/debug-key',{seconds:180})
  const blocker=join(pathOf(id),'binds','test-'+suffix)
  mkdirSync(blocker,{recursive:true})
  const file=join(blocker,marker)
  writeFileSync(file,marker,{flag:'wx'})
  try{
    if(!expire){
      const fault=await me.api('/sandboxes/'+id,undefined,'DELETE',{},[503])
      assert.equal(fault.reason,'cleanup_pending')
      redacted(fault)
    }
    const r=await until(async()=>{
      const current=await receipt(id)
      return current?.fault&&current
    },'等待清理中断')
    redacted(r)
    assert.equal(r.cause,expire?'lifetime_end':'delete')
    // 撤销入口与清理完成是两个时刻。用未能卸载的工作盘固定住这段窗口。
    await fails(me.api('/sandboxes/'+id),404)
    const events=await me.ui('events?q='+id)
    assert.ok(!events.some(e=>e.state==='deleted'))
    assert.ok(!live(id)&&existsSync(file)&&r.revision>0)
    assert.equal(r.fault,'workspace')
    assert.equal(r.scope.debugKeys,1)
    assert.ok(!r.completedAt&&r.retryAt>r.startedAt&&r.attempts===1)
    const stopped=await me.ui('sandboxes/'+id)
    assert.ok(stopped.state==='deleting'&&!stopped.lifecycle.autoResume&&stopped.computeSeconds>0)
    await fails(me.api('/sandboxes/'+id+'/connect',{}),404)
    await fails(request('/health',{'x-access-token':row.envdAccessToken,'e2b-sandbox-id':id}),404)
    await fails(request('/sandboxes',{'x-api-key':temp.secret}),401)
    const action={action:'reconcile',revision:r.revision,reason:'重试清理 '+r.id}
    await fails(viewer.ui('sandboxes/'+id+'/actions',action),403)
    await fails(admin.ui('sandboxes/'+id+'/actions',{...action,revision:r.revision-1}),409)
    assert.equal((await me.ui('sandboxes/'+id)).computeSeconds,stopped.computeSeconds)
    return r
  }finally{unlinkSync(file)}
}
const r=await pending(true)
const retry='sandboxes/'+r.sandboxID+'/actions'
await admin.ui(retry,{action:'reconcile',revision:r.revision,reason:'重试清理 '+r.id})
const recovered=await receipt(r.sandboxID)
assert.ok(recovered.id===r.id&&recovered.completedAt&&recovered.attempts===2&&!recovered.fault)
assert.ok(!existsSync(pathOf(r.sandboxID)))
assert.equal(recovered.cause,'lifetime_end')
const terminal=(await me.ui('events?q='+r.sandboxID)).filter(e=>e.state==='deleted')
assert.deepEqual(terminal.map(e=>e.action),['lifetime_end'])
console.log('PASS 绝对到期后入口已撤销，清理重试沿用原工单且只发布一次到期终态')
const audits=await admin.ui('audit?q='+r.sandboxID)
assert.ok(audits.some(a=>a.action==='ops.reconcile.succeeded'))
redacted(audits)
console.log('PASS 非空卸载目录不误报完成，临时权限已撤销，旧版本和观察员拒绝，管理员重试未清项并保留审计')
const expiring=await me.api('/sandboxes',{timeout:3,autoPause:false})
const automatic=await until(()=>receipt(expiring.sandboxID).then(r=>r?.completedAt&&r),'到期删除')
assert.equal(automatic.cause,'lease_end')
assert.ok(automatic.startedAt>=automatic.dueAt&&!live(expiring.sandboxID))
console.log('PASS 到期回收记录实际截止时间和完成时间')

const retryByTimer=await pending()
// 同一工作区内，API Key 创建者和控制台所有者也是两个独立主体。删除后仍按原主体隔离回执。
const mine=(await me.api('/sandboxes',{visibility:'private',idleSeconds:240})).sandboxID
await fails(me.ui(report(mine)),404)
await me.api('/sandboxes/'+mine+'/pause',{})
assert.ok(existsSync(join(pathOf(mine),'snapshot')))
await me.remove(mine)
assert.ok(!existsSync(pathOf(mine)))
const hidden=(await admin.ui(report(mine))).receipts[0]
assert.ok(hidden.completedAt)
await fails(me.ui('governance?ticket='+hidden.id),404)
assert.ok(!(await me.ui('governance')).receipts.some(r=>r.sandboxID===mine))
const owned=(await request('/sandboxes',me.login,{visibility:'private',idleSeconds:240})).sandboxID
assert.equal((await me.ui(report(owned))).plan.sandboxID,owned)
await request('/sandboxes/'+owned,me.login,undefined,'DELETE')
assert.ok((await receipt(owned)).completedAt)
console.log('PASS 暂停时直接释放检查点，同工作区区分私享 API 主体和控制台所有者')
// 只有镜像包含可选 Chromium 模板时，才实测浏览器进程、接管与分享回收。
if(existsSync(join('.cache/images',readFileSync('.cache/image','utf8').trim(),'opt/browser/chrome-headless-shell'))){
  const id=(await me.api('/sandboxes',{templateID:'browser',idleSeconds:240})).sandboxID
  const endpoint='/sandboxes/'+id+'/browser'
  await me.ui('sandboxes/'+id+'/tool',{type:'write',path:'public/index.html',
    data:Buffer.from('<main>'+marker+'</main><script>document.cookie="task=1"</script>').toString('base64')})
  await me.api(endpoint,{action:'start'})
  await me.api(endpoint,{action:'navigate',url:'http://127.0.0.1:8000/'})
  const {control}=await me.ui('sandboxes/'+id+'/browser',{action:'takeover'})
  const act=(action,params)=>request('/console'+endpoint,{...me.login,'x-browser-control':control},{action,...params})
  assert.equal((await act('layout',{enabled:true})).count,1)
  assert.ok((await act('share',{ttl:120})).shared)
  const evidence=(await me.ui(report(id))).plan
  assert.ok(evidence.scope.browser&&live(id))
  await me.remove(id)
  await fails(act('frames'),404)
  await fails(me.api(endpoint),404)
  const complete=await receipt(id)
  redacted([evidence,complete,await admin.ui('audit?q='+id)])
  assert.ok(complete.completedAt&&!live(id)&&!existsSync(pathOf(id)))
  console.log('PASS Chromium 资料、接管和分享随实例回收，旧控制请求无法读取布局')
}
const exe=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
const browser=await chromium.launch({executablePath:exe,headless:true,args:['--disable-background-networking','--disable-dev-shm-usage']})
const errors=[]
async function consolePage(ops){
  const {ticket}=ops?await admin.api('/admin/tickets',{role:'ops'}):await me.api('/ops/tickets',{})
  const page=await browser.newPage({viewport:ops?{width:1440,height:900}:{width:1280,height:800},locale:'zh-CN'})
  page.setDefaultTimeout(12000)
  await page.route('**/*',r=>{
    const url=new URL(r.request().url())
    return url.origin===root||['blob:','data:'].includes(url.protocol)?r.continue():r.abort()
  })
  page.on('pageerror',e=>errors.push(e.name))
  page.on('response',r=>{if(r.status()>=500)errors.push(r.status()+' '+new URL(r.url()).pathname)})
  // 票据只进本机测试网关，任何异常都不输出地址。
  await page.goto(root+(ops?'/admin/sandboxes':'/sandbox/instances')+'#login='+ticket).catch(()=>{throw new Error('控制台登入失败')})
  const dialog=page.getByRole('dialog').last()
  const btn=(name,area=dialog)=>area.getByRole('button',{name,exact:true}).click()
  const shot=async name=>{
    assert.ok(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth&&d.getBoundingClientRect().right<=innerWidth))
    redacted(await dialog.innerText())
    mkdirSync('.cache/screens',{recursive:true})
    await page.screenshot({path:'.cache/screens/'+name+'.png',animations:'disabled'})
  }
  return {page,btn,dialog,shot}
}
try{
  const id=(await me.api('/sandboxes',{metadata:{name:'governance-'+suffix},idleSeconds:240})).sandboxID
  const user=await consolePage(false)
  await user.btn('governance-'+suffix,user.page)
  await user.btn('删除计划')
  await user.dialog.getByText('随实例清理',{exact:true}).waitFor()
  await user.shot('governance-plan')
  await user.btn('数据边界')
  await user.dialog.getByText('备份与副本',{exact:true}).waitFor()
  await user.shot('governance-policy')
  await user.btn('删除计划与回执')
  await user.dialog.getByLabel('实例 ID 或工单号').fill(done.id)
  await user.btn('查询')
  await user.dialog.getByText('清理完成',{exact:true}).waitFor()
  await user.shot('governance-done')
  const downloaded=user.page.waitForEvent('download')
  await user.btn('导出回执')
  const file=await downloaded
  assert.equal(file.suggestedFilename(),done.id+'.json')
  const evidence=JSON.parse(readFileSync(await file.path(),'utf8'))
  redacted(evidence)
  assert.deepEqual(evidence,done)
  await user.page.close()
  await me.remove(id)
  const oncall=await consolePage(true)
  const open=await pending()
  await oncall.btn('数据治理',oncall.page)
  await oncall.btn(open.id)
  await oncall.dialog.getByText('工作盘卸载或目录清理未完成',{exact:true}).waitFor()
  await oncall.shot('governance-admin')
  await oncall.btn('重试未清项')
  await oncall.btn('继续清理')
  await oncall.dialog.getByText('清理完成',{exact:true}).waitFor()
  const resolved=await receipt(open.sandboxID)
  assert.ok(resolved.id===open.id&&resolved.attempts===2&&!existsSync(pathOf(open.sandboxID)))
  assert.deepEqual(errors,[])
  console.log('PASS 桌面控制台从实例查看删除计划与数据边界，导出回执无敏感标记，值班人员从工单重试完成')
}finally{await browser.close()}

const retried=await until(()=>receipt(retryByTimer.sandboxID).then(r=>r?.completedAt&&r),'自动重试',45)
assert.ok(retried.id===retryByTimer.id&&retried.attempts===2&&retried.completedAt>=retryByTimer.retryAt)
assert.ok(!existsSync(pathOf(retried.sandboxID)))
console.log('PASS 现有回收器按重试时间继续未完成的清理')
await Promise.all([me,other,admin,viewer].map(v=>v.logout()))
