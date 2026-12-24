// J16 在一次性验收命名空间走四个独立桌面。官方 SDK 接入租户页面创建的原实例，核对双端授权与审计。
import { chromium } from 'playwright-core'
import { Sandbox } from '@e2b/code-interpreter'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { existsSync, readFileSync } from 'node:fs'
import { createServer } from 'node:net'
import { createInterface } from 'node:readline'
import { assert, client, request, root, save, sleep } from './runtime.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_TEST_SMTP||'',/^[1-5][0-9]{4}$/)
const admin=await client('admin'),viewer=await client('viewer')
const tag=randomBytes(5).toString('hex'),email='govern-'+tag+'@opensandbox.test'
const title='验收租户-'+tag,teamName='计算组-'+tag,name='batch-'+tag
const marker='tenant-content-'+randomBytes(12).toString('hex')
const faults=[],proof={executor:env.OPENSANDBOX_EXECUTOR}
let browser,tenant,first,second,observer,account,team,auth,code,nextCode=0,sid,volume,child,guest

// 仅为本次测试的邮箱暂存一封验证码，禁止将邮件或登录态写到日志和验收报告。
const smtp=createServer(socket=>{
  socket.setTimeout(15000,()=>socket.destroy())
  socket.on('error',()=>socket.destroy())
  socket.write('220 localhost ESMTP\r\n')
  let message
  createInterface({input:socket}).on('line',line=>{
    if(message){
      if(line!=='.'){message.push(line);return}
      const separator=message.indexOf('')
      const headers=message.slice(0,separator).join('\n')
      const body=message.slice(separator+1).join('\n')
      if(headers.match(/^To: (\S+)$/im)?.[1]===email){
        const content=/encoding: base64/i.test(headers)?Buffer.from(body,'base64').toString():body
        code=content.match(/^\d{6}$/m)?.[0]
      }
      message=null
    }else if(/^EHLO|^HELO/.test(line))return socket.write('250-localhost\r\n250 8BITMIME\r\n')
    else if(line==='QUIT')return socket.end('221 bye\r\n')
    else if(line==='DATA'){message=[];return socket.write('354 data\r\n')}
    socket.write('250 ok\r\n')
  })
})
const button=(p,name)=>p.getByRole('button',{name,exact:true})
const click=(p,name)=>button(p,name).click()
const nav=(p,name)=>p.getByRole('link',{name,exact:true}).click()
const dialog=p=>p.getByRole('dialog').last()
const field=(p,label)=>p.getByLabel(label).first()
const text=(p,t)=>p.getByText(t,{exact:true}).first().waitFor()
const row=(p,t)=>p.getByRole('row').filter({hasText:t}).first()
const search=(p,q)=>p.getByRole('searchbox').fill(q)
const menu=async(p,area,action,label='更多操作')=>{
  await click(area,label)
  await p.getByRole('menuitem',{name:action,exact:true}).click()
}
const denied=(promise,status)=>assert.rejects(promise,e=>e.status===status)
const own=path=>request('/console/'+path,auth)
const pass=stage=>{assert.deepEqual(faults,[]);console.log('PASS J16 '+stage)}
async function page(){
  const p=await browser.newPage({viewport:{width:1440,height:920},locale:'zh-CN',timezoneId:'Asia/Shanghai'})
  p.setDefaultTimeout(16000)
  await p.route('**/*',route=>{
    const url=new URL(route.request().url())
    return url.origin===root||['data:','blob:'].includes(url.protocol)?route.continue():route.abort()
  })
  p.on('pageerror',e=>faults.push(e.name))
  p.on('response',r=>{if(r.status()>=500)faults.push(r.status()+' '+new URL(r.url()).pathname)})
  return p
}
async function operator(role,operator,path){
  const {ticket}=await admin.api('/admin/tickets',{role,operator})
  const p=await page()
  await p.goto(root+'/admin/'+path+'#login='+ticket)
  await p.getByRole('navigation').waitFor()
  assert.equal(new URL(p.url()).hash,'')
  return p
}
// 逐次匹配用户点击对应的写请求。轮询不能充当回执，超时不重放创建、分叉或审批。
async function submit(p,label,path,area=dialog(p)){
  const [response]=await Promise.all([p.waitForResponse(r=>r.url()===root+path&&r.request().method()!=='GET',{timeout:240000}),click(area,label)])
  return response
}
async function ok(response){
  assert.ok(response.ok(),response.request().method()+' '+new URL(response.url()).pathname+' HTTP '+response.status())
  return response.status()===204?null:response.json()
}
async function download(p,label,area=p){
  const [file]=await Promise.all([p.waitForEvent('download'),click(area,label)])
  const data=readFileSync(await file.path(),'utf8')
  assert.ok(!data.includes(marker)&&!data.includes(auth['x-opensandbox-session']),'导出含租户内容或凭据')
  return JSON.parse(data)
}
async function login(){
  await text(tenant,'登录智能体沙箱')
  await field(tenant,'邮箱').fill(email)
  if(nextCode>Date.now())await sleep(nextCode-Date.now())
  const challenge=await ok(await submit(tenant,'发送验证码','/console/login/code',tenant))
  nextCode=Date.now()+challenge.resendAfter*1000
  await text(tenant,'验证邮箱')
  assert.ok(code,'回环 SMTP 未收到验证码')
  // 刷新后续用已发送的验证码，不能重新发信或保存用户输入。
  await field(tenant,'邮箱验证码').fill('123')
  await tenant.reload()
  await text(tenant,'验证邮箱')
  assert.equal(await field(tenant,'邮箱验证码').inputValue(),'')
  await tenant.getByText(/秒后重发/).waitFor()
  await field(tenant,'邮箱验证码').fill(code)
  code=null
  const {session}=await ok(await submit(tenant,'登录','/console/login',tenant))
  await tenant.getByRole('navigation').waitFor()
  assert.equal(await tenant.evaluate(()=>sessionStorage.getItem('opensandbox.emailChallenge')),null)
  auth={'x-opensandbox-session':session}
  return own('me')
}
async function switchTo(t){
  await menu(tenant,tenant,t.name,'切换工作区')
  await text(button(tenant,'切换工作区'),t.name)
  auth['x-opensandbox-team']=t.id
  assert.equal((await own('me')).team,t.id)
}
async function setup(){
  first=await operator('admin','reviewA','mailer')
  const config=await admin.ui('mailer')
  if(!config.configured){
    await click(first,'配置发件邮箱')
    await field(dialog(first),'发件邮箱').fill('opensandbox@portal.test')
    await field(dialog(first),'Google 应用专用密码').fill(randomBytes(8).toString('hex'))
    await ok(await submit(first,'验证并保存','/admin/api/mailer'))
  }
  await text(first,'已配置')
  await nav(first,'租户与配额')
  await click(first,'新增租户')
  await field(dialog(first),'租户名称').fill(title)
  await field(dialog(first),'所有者邮箱').fill(email)
  account=await ok(await submit(first,'创建','/admin/api/accounts'))
  await text(row(first,title),'已启用')
  tenant=await page()
  await tenant.goto(root+'/sandbox/instances')
  const me=await login()
  assert.equal(me.team,account.team)
  account.original=me.teams.find(t=>t.id===me.team)
  await menu(tenant,tenant,'新建工作区','切换工作区')
  await field(dialog(tenant),'工作区名称').fill(teamName)
  team=await ok(await submit(tenant,'创建并切换','/console/teams'))
  await text(button(tenant,'切换工作区'),teamName)
  auth['x-opensandbox-team']=team.id
  assert.equal((await own('me')).team,team.id)
  pass('回环收件、独立租户首次授权和新工作区')
}
async function compete(){
  await nav(tenant,'配额管理')
  const current=(await own('quota')).limits.active
  await click(tenant,'申请调整运行中沙箱')
  await field(dialog(tenant),'申请后的配额').fill(String(current+3))
  await field(dialog(tenant),'申请原因').fill('并行回归需要额外运行名额')
  const app=await ok(await submit(tenant,'提交申请','/console/applications'))
  assert.equal(app.status,'pending')
  await click(tenant,'申请记录')
  await text(row(tenant,'运行中沙箱'),'待审批')
  await nav(first,'配额审批')
  second=await operator('admin','reviewB','reviews')
  const pages=[first,second]
  const remarks=['按首批容量部分通过','按第二批容量部分通过']
  // 等到两个独立会话都打开同一张旧单，且提交值不同，再同时批准。
  await Promise.all(pages.map(async(p,i)=>{
    await search(p,app.id)
    await click(row(p,teamName),'审批')
    await text(dialog(p),app.id)
    await field(dialog(p),'批准后的配额').fill(String(current+i+1))
    await field(dialog(p),'审批意见').fill(remarks[i])
  }))
  const responses=await Promise.all(pages.map(p=>submit(p,'提交审批','/admin/api/applications/'+app.id)))
  assert.deepEqual(responses.map(r=>r.status()).sort(),[200,409])
  const winner=responses.findIndex(r=>r.ok()),loser=pages[1-winner]
  const approved=await responses[winner].json()
  assert.equal(approved.result,current+winner+1)
  await dialog(loser).getByText(/该申请已处理/).waitFor()
  await click(dialog(loser),'取消')
  await Promise.all(pages.map(async p=>{
    await click(p,'刷新')
    await field(p,'申请状态').selectOption('partial')
    await text(row(p,teamName),'部分通过')
    await text(row(p,teamName),String(approved.result))
  }))
  await click(tenant,'刷新')
  const item=row(tenant,'运行中沙箱')
  await text(item,'部分通过')
  await click(item,'详情')
  await text(dialog(tenant),remarks[winner])
  await text(dialog(tenant),'平台审批员')
  const ownApplications=await own('applications')
  assert.equal(ownApplications.find(a=>a.id===app.id).reviewer,'operator/oncall')
  assert.ok(!JSON.stringify(ownApplications).includes('operator/admin/'))
  const accountQuota=await admin.ui('accounts/'+account.account+'/quota')
  assert.equal(accountQuota.applications.find(a=>a.id===app.id).reviewer,approved.reviewer)
  assert.equal(approved.reviewer,'operator/admin/'+['reviewA','reviewB'][winner])
  await text(dialog(tenant),String(approved.result))
  assert.equal(await dialog(tenant).getByText(remarks[1-winner]).count(),0)
  await click(dialog(tenant),'关闭')
  const decisions=(await admin.ui('audit?q='+app.id)).filter(a=>a.action==='quota.approved')
  assert.equal(decisions.length,1)
  assert.equal(decisions[0].rid,responses[winner].headers()['x-request-id'])
  const conflict=(await admin.ui('requests?q='+responses[1-winner].headers()['x-request-id']))[0]
  assert.equal(conflict.status,409)
  assert.equal((await own('quota')).limits.active,approved.result)
  proof.approval={from:current,requested:app.target,effective:approved.result,conflict:conflict.status}
  pass('两张旧审批页面竞争，409 未覆盖，租户与管理员可见部分通过及唯一生效值')
}

const info=()=>own('sandboxes/'+sid)
const action=label=>menu(tenant,row(tenant,sid),label,'更多操作 '+name)
const memory='运行内存（MiB）'
async function teamLimit(p,metric,value){
  const ops=p!==tenant,area=ops?dialog(p):p
  await field(area,'配额范围').selectOption(team.id)
  await search(area,metric)
  await click(area,'调整工作区'+metric)
  if(value===null)await click(dialog(p),'恢复继承')
  else await field(dialog(p),'工作区上限').fill(String(value))
  if(ops)await field(dialog(p),'操作原因').fill('核对用量后恢复继承账号配额')
  const path=ops?'/admin/api/accounts/'+account.account+'/teams/':'/console/teams/'
  await ok(await submit(p,'保存',path+team.id+'/quota'))
  await text(row(area,metric),value===null?'账号总额':'自定义')
}
async function shell(p,target,command,result){
  await click(row(p,target),'工具')
  await field(dialog(p),'命令或代码').fill(command)
  const output=await ok(await submit(p,'运行','/console/sandboxes/'+target+'/tool'))
  assert.equal(output.exitCode,0)
  assert.ok(Buffer.from(output.stdout,'base64').toString().trim()===result)
  await dialog(p).locator('pre').filter({hasText:result}).first().waitFor()
  await click(dialog(p),'关闭')
}
async function sdkFiles(){
  // 只给当前工作区的这一台实例签发文件权限。复用页面的工作盘，禁止用 SDK 再创建实例。
  const key=await request('/console/keys',auth,{description:'J16 文件互读',policy:{sandboxID:sid,actions:['files']}})
  const file='/home/user/sdk-marker',value='sdk-'+marker
  try{
    const box=await Sandbox.connect(sid,{apiKey:key.secret,apiUrl:root,sandboxUrl:root,
      debug:false,retries:0,requestTimeoutMs:240000})
    assert.ok(box.sandboxId===sid)
    assert.ok(await box.files.read('/home/user/persisted')===marker)
    await box.files.write(file,value)
    assert.ok(await box.files.read(file)===value)
  }catch{
    // 原始 SDK 错误可能含带授权信息的地址。回归日志只保留失败阶段。
    throw new Error('J16 官方 E2B SDK 连接或文件互读失败')
  }finally{
    await request('/console/keys/'+key.id,auth,undefined,'DELETE')
  }
  await shell(tenant,sid,'cat '+file,value)
  // 通过本次独占的密钥标识核对审计链路，仅把执行代次留在内存中供后续拒绝证据比对。
  const records=await admin.ui('requests?q='+key.id)
  const matched=records.filter(r=>r.actor===key.id&&r.team===team.id&&r.sid===sid&&r.status>=200&&r.status<300)
  assert.ok(matched.filter(r=>r.route==='GET /files').length>=2)
  const write=matched.find(r=>r.route==='POST /files')
  assert.ok(write?.trace.worker?.sid===sid&&Number.isInteger(write.trace.worker.generation))
  return write.trace.worker.generation
}
async function refuse(){
  // 运行名额只够一个克隆，内存只够父实例。先证明拒绝无副作用，再经值班交接解除内存限制。
  await click(tenant,'配额用量')
  await teamLimit(tenant,'运行中沙箱',2)
  await teamLimit(tenant,memory,256)
  await nav(tenant,'沙箱实例')
  await click(tenant,'创建沙箱')
  await field(dialog(tenant),'实例名称').fill(name)
  await field(dialog(tenant),'空闲时长').fill('900')
  const parent=await ok(await submit(tenant,'创建沙箱','/sandboxes'))
  sid=parent.sandboxID
  guest={'e2b-sandbox-id':sid,'x-access-token':parent.envdAccessToken}
  await text(row(tenant,sid),'运行中')
  await shell(tenant,sid,'printf '+marker+' > persisted && cat persisted',marker)
  const sdkGeneration=await sdkFiles()
  await switchTo(account.original)
  await text(tenant,'暂无沙箱实例')
  await denied(info(),404)
  await switchTo(team)
  await text(row(tenant,sid),'运行中')
  await action('调整规格')
  await field(dialog(tenant),'内存（MiB）').fill('384')
  await dialog(tenant).getByText(/每小时增加/).waitFor()
  const rejected=await submit(tenant,'调整规格','/sandboxes/'+sid+'/resources')
  assert.equal(rejected.status(),429)
  const rid=rejected.headers()['x-request-id']
  const refusal=await rejected.json()
  assert.equal(refusal.reason,'team_quota')
  await text(dialog(tenant),rid)
  await dialog(tenant).getByText(/工作区运行内存配额不足/).first().waitFor()
  const before=await info()
  assert.equal(before.actual.memoryMB,256)
  assert.equal(before.lastResize.requestID,rid)
  assert.equal(before.lastResize.outcome,'refused')
  await click(dialog(tenant),'取消')
  proof.refusal={reason:refusal.reason,status:rejected.status(),effective:before.actual.memoryMB}
  pass('切换工作区隔离实例，真实在线变配被工作区内存限额拒绝，实际资源不变')
  return {rid,sdkGeneration}
}

async function inspectRequest(p,rid){
  const hit=row(p,sid)
  await text(hit,'429')
  await text(hit,'已拒绝')
  await text(hit,'team_quota')
  await hit.getByRole('button',{name:/PATCH .*resources/}).click()
  await text(dialog(p),rid)
  await dialog(p).getByText(/HTTP 429/).waitFor()
}
async function handle(p,id,label,reason){
  await menu(p,row(p,sid),label)
  await field(dialog(p),label==='交班'?'交班记录':'操作原因').fill(reason)
  const updated=await ok(await submit(p,label,'/admin/api/incidents/'+id))
  await text(row(p,sid),label==='交班'?'告警中':'已认领')
  return updated
}
async function investigate(rid,sdkGeneration){
  await nav(first,'事件与审计')
  await click(first,'请求记录')
  await search(first,rid)
  await inspectRequest(first,rid)
  const linked='关联告警 · team_quota'
  await text(dialog(first),linked)
  for(const k of ['执行进程','资源池','实例代次','链路'])await text(dialog(first),k)
  await click(dialog(first),'导出证据')
  const reason='核查变配拒绝 '+tag
  await field(dialog(first),'操作原因').fill(reason)
  const evidence=await download(first,'导出',dialog(first))
  const r=evidence.request,worker=r.trace.worker
  assert.equal(r.rid,rid)
  assert.equal(r.sid,sid)
  assert.equal(r.team,team.id)
  assert.equal(r.outcome,'rejected')
  assert.equal(r.reason,'team_quota')
  assert.equal(evidence.export.actor,'operator/admin/reviewA')
  assert.equal(worker.sid,sid)
  assert.equal(worker.node,evidence.session.node)
  assert.equal(worker.generation,evidence.session.generation)
  assert.equal(worker.generation,sdkGeneration)
  proof.sdk={pageToSdk:true,sdkReadBack:true,sdkToPage:true,sameInstanceAndGeneration:true,keyRevoked:true}
  pass('官方 E2B JS SDK 与租户页面在原实例双向读写，文件写入与运维拒绝证据命中同一实例和代次')
  assert.equal(worker.pool,evidence.session.pool)
  assert.ok(evidence.events.some(e=>e.sid===sid&&e.action==='resize_refused'))
  assert.equal(evidence.incidents.length,1)
  const id=evidence.incidents[0].id
  assert.ok((await admin.ui('audit?q='+rid)).some(a=>a.action==='trace.export'&&a.detail===reason))
  await click(dialog(first),linked)
  await text(row(first,sid),'告警中')
  assert.equal(await first.getByRole('searchbox').inputValue(),id)
  const ack=await handle(first,id,'认领告警','核对工作区内存上限')
  assert.equal(ack.assignee,evidence.export.actor)
  const note='保持实例在线，核实账号余量后再调整 '+tag
  const open=await handle(first,id,'交班',note)
  assert.equal(open.assignee,null)
  await nav(second,'告警与值班')
  await search(second,id)
  const next=await handle(second,id,'认领告警','接班并核实当前规格')
  assert.equal(next.assignee,'operator/admin/reviewB')
  assert.equal(next.revision,ack.revision+2)
  await click(row(second,sid),'详情')
  await text(dialog(second),note)
  await text(dialog(second),ack.assignee)
  await text(dialog(second),next.assignee)
  await click(dialog(second),'关联请求')
  await inspectRequest(second,rid)
  await click(dialog(second),'定位实例')
  await text(row(second,sid),'运行中')
  await text(row(second,sid),worker.node)
  proof.handoff={claims:2,revisions:next.revision-ack.revision,workerLinked:true}
  pass('真实拒绝追到执行进程、代次、事件及告警，下载脱敏证据并交班，下一班从告警回到原请求和实例')
  return id
}
async function visibility(rid,id){
  // 同一请求分别用只读运维与租户浏览。既验证页面不提供越权入口，也用原接口确认拒绝。
  observer=await operator('viewer','watch','audit?tab=requests&q='+rid)
  await inspectRequest(observer,rid)
  await text(dialog(observer),'关联告警 · team_quota')
  assert.equal(await button(dialog(observer),'导出证据').count(),0)
  await denied(viewer.ui('requests/'+rid+'/export',{reason:'只读角色不得导出'}),403)
  await denied(request('/admin/api/requests/'+rid,auth),403)
  await click(dialog(observer),'关联告警 · team_quota')
  await text(row(observer,sid),'已认领')
  assert.equal(await button(row(observer,sid),'更多操作').count(),0)
  await nav(tenant,'事件中心')
  await click(tenant,'请求记录')
  await search(tenant,rid)
  await inspectRequest(tenant,rid)
  assert.equal(await button(dialog(tenant),'导出证据').count(),0)
  assert.equal(await dialog(tenant).getByText('执行进程',{exact:true}).count(),0)
  await tenant.context().grantPermissions(['clipboard-read','clipboard-write'],{origin:root})
  await tenant.bringToFront()
  await click(dialog(tenant),'复制脱敏诊断摘要')
  await tenant.waitForFunction(async id=>(await navigator.clipboard.readText()).includes(id),rid)
  const summary=JSON.parse(await tenant.evaluate(()=>navigator.clipboard.readText()))
  await click(dialog(tenant),'查看工作区配额')
  await button(tenant,'配额用量').waitFor()
  pass('租户按请求号定位变配拒绝，实读剪贴板核对脱敏摘要并跳转配额用量')
  await nav(tenant,'事件中心')
  await click(tenant,'请求记录')
  await search(tenant,rid)
  await text(row(tenant,sid),'team_quota')
  const records=await download(tenant,'导出')
  assert.equal(records.length,1)
  assert.equal(records[0].rid,rid)
  assert.deepEqual(summary,{rid,ts:records[0].ts,status:429,outcome:"rejected",ms:records[0].ms,reason:"team_quota"})
  assert.equal(records[0].trace.worker,undefined)
  assert.equal(records[0].api,undefined)
  assert.equal((await own('incidents?q='+id))[0].assignee,'operator/oncall')
  assert.ok(!JSON.stringify(records).includes('operator/admin/'))
  proof.exports={adminEvidence:true,viewerDenied:true,tenantRequests:records.length}
  pass('只读观察员不可导出或处置，租户仅导出当前请求，执行进程与值班身份已隐藏')
}

async function recover(id){
  await nav(second,'租户与配额')
  await search(second,account.account)
  await click(row(second,title),'配额详情')
  await teamLimit(second,memory,null)
  await click(dialog(second),'关闭')
  await nav(tenant,'沙箱实例')
  await action('调整规格')
  await text(dialog(tenant),'最近调整 · 未调整')
  await field(dialog(tenant),'内存（MiB）').fill('384')
  const response=await submit(tenant,'调整规格','/sandboxes/'+sid+'/resources')
  const changed=await ok(response)
  assert.equal(changed.actual.memoryMB,384)
  const after=await info()
  assert.equal(after.lastResize.outcome,'applied')
  assert.equal(after.lastResize.requestID,response.headers()['x-request-id'])
  assert.equal(after.actual.memoryMB,384)
  await click(row(tenant,sid),name)
  await text(dialog(tenant),'最近调整 · 已生效')
  await text(dialog(tenant),'内存 256 → 384 MiB')
  await dialog(tenant).getByText(/停顿 ≤ \d+ ms/).waitFor()
  await click(dialog(tenant),'关闭')
  await text(row(first,sid),'已恢复')
  const settled=await admin.ui('incidents/'+id)
  assert.equal(settled.incident.state,'resolved')
  assert.equal(settled.changes.filter(a=>a.action==='alert.ack').length,2)
  assert.equal(settled.changes.filter(a=>a.action==='alert.handoff').length,1)
  proof.resize={actualMB:after.actual.memoryMB,outcome:after.lastResize.outcome,alarm:settled.incident.state}
  pass('接班人恢复工作区继承，租户重提交后实测内存与最近记录一致，原告警恢复')
}
async function mount(){
  await nav(tenant,'存储卷')
  await click(tenant,'创建存储卷')
  await field(dialog(tenant),'卷名称').fill('data-'+tag)
  await field(dialog(tenant),'容量（MiB）').fill('32')
  volume=await ok(await submit(tenant,'创建存储卷','/console/volumes'))
  const item=row(tenant,volume.name),access='/console/volumes/'+volume.id+'/access'
  const path='/sandboxes/'+sid+'/volume-mounts'
  async function attach(){
    await nav(tenant,'沙箱实例')
    await action('挂载存储卷')
    await field(dialog(tenant),'存储卷').selectOption(volume.id)
    await field(dialog(tenant),'挂载路径').fill('/mnt/live/data')
    const added=await ok(await submit(tenant,'挂载',path))
    assert.deepEqual(added.volumeMounts,[{id:volume.id,path:'/mnt/live/data',readOnly:false}])
  }
  async function detach(){
    await action('管理存储卷')
    await text(dialog(tenant),volume.name)
    await text(dialog(tenant),'/mnt/live/data')
    await click(dialog(tenant),'卸载')
    const detached=await ok(await submit(tenant,'卸载',path))
    assert.deepEqual(detached.volumeMounts,[])
    await text(tenant,'存储卷已卸载')
    await click(dialog(tenant),'关闭')
    assert.deepEqual((await info()).volumeMounts,[])
  }
  async function toggle(block,revision){
    const label=block?'停用挂载':'恢复挂载'
    await click(item,label)
    if(block)await dialog(tenant).getByText(/仍按容量计费/).waitFor()
    const updated=await ok(await submit(tenant,label,access))
    assert.equal(updated.mountBlocked,block)
    assert.equal(updated.accessRevision,revision+1)
    // 限定到同一行，防止把操作成功的短提示误判成列表已经刷新。
    await text(item,block?'挂载已停用':'就绪')
    await button(item,block?'恢复挂载':'停用挂载').waitFor()
    const current=(await own('volumes')).find(v=>v.id===volume.id)
    assert.equal(current.mountBlocked,block)
    assert.equal(current.accessRevision,updated.accessRevision)
    assert.equal(current.sizeMB,32)
  }
  await text(item,'读写')
  await attach()
  await shell(tenant,sid,'cp persisted /mnt/live/data/proof && cat /mnt/live/data/proof',marker)
  await nav(tenant,'存储卷')
  await click(item,'停用挂载')
  const busy=await submit(tenant,'停用挂载',access)
  assert.equal(busy.status(),409)
  assert.equal((await busy.json()).reason,'volume_in_use')
  await text(dialog(tenant),busy.headers()['x-request-id'])
  assert.ok(await button(dialog(tenant),'停用挂载').isDisabled())
  await click(dialog(tenant),'取消')
  await text(item,'就绪')
  await nav(tenant,'沙箱实例')
  await detach()
  pass('租户在线挂载、写入并读回变配前工作盘数据，卸载释放独占写入')
  await nav(tenant,'存储卷')
  await toggle(true,0)
  // 旧版本不能恢复权限，直接调用热挂载接口也不能绕过停用状态。
  await denied(request(access,auth,{mountBlocked:false,expectedRevision:0},'PATCH'),409)
  await denied(request(path,auth,{name:volume.id,path:'/mnt/live/data',expectedRevision:(await info()).revision}),403)
  assert.deepEqual((await info()).volumeMounts,[])
  await toggle(false,1)
  await attach()
  await shell(tenant,sid,'cat /mnt/live/data/proof',marker)
  await detach()
  proof.volumeAccess={inUse:409,stale:409,blocked:403,restored:true,dataPreserved:true}
  pass('使用中停用被拒，卸载后可停用，旧版本与新挂载均被拒，恢复挂载后读回原卷内容')
}
async function fork(){
  await action('克隆沙箱')
  await field(dialog(tenant),'克隆数量').fill('2')
  await field(dialog(tenant),'快照模式').selectOption('filesystem')
  const branches=await ok(await submit(tenant,'克隆沙箱','/sandboxes/'+sid+'/fork'))
  assert.equal(branches.length,2)
  child=branches.find(r=>r.sandbox)?.sandbox.sandboxID
  assert.ok(child)
  const failure=branches.find(r=>r.error)?.error
  assert.equal(failure.reason,'team_quota')
  assert.equal(failure.metric,'active')
  await text(dialog(tenant),'克隆结果')
  await text(row(dialog(tenant),child),'创建成功')
  await text(dialog(tenant),failure.message)
  await click(dialog(tenant),'关闭')
  await text(row(tenant,child),'运行中')
  await shell(tenant,child,'cat persisted',marker)
  const quota=await own('quota')
  assert.equal(quota.usage.active,2)
  proof.fork={requested:branches.length,success:1,rejected:failure.metric}
  pass('两个分叉仅一个获准，逐项核对成功实例、失败原因、工作盘与运行名额')
}

async function reauthorize(){
  await nav(first,'租户与配额')
  await search(first,account.account)
  const accountRow=row(first,title)
  async function change(label,state,reason){
    await menu(first,accountRow,label)
    await field(dialog(first),'操作原因').fill(reason)
    await ok(await submit(first,label,'/admin/api/accounts/'+account.account))
    await text(accountRow,state)
  }
  const previous=auth
  assert.equal(await request('/health',guest),true)
  await change('停用账号','已停用','暂停测试账号访问')
  await denied(info(),403)
  await denied(request('/health',guest),404)
  // 保留停用时的真实页面，等待控制台轮询撤销权限，不能靠刷新或清空浏览器代替服务端失效。
  await tenant.getByText('登录智能体沙箱',{exact:true}).waitFor({timeout:30000})
  assert.equal(await row(tenant,sid).count(),0)
  await change('启用账号','已启用','恢复并要求重新授权')
  await denied(info(),401)
  await denied(request('/health',guest),404)
  const me=await login()
  assert.ok(auth['x-opensandbox-session']!==previous['x-opensandbox-session'])
  assert.equal(me.team,account.team)
  await switchTo(team)
  await text(row(tenant,sid),'运行中')
  await shell(tenant,sid,'cat persisted',marker)
  await denied(request('/console/me',previous),401)
  assert.equal((await own('quota')).limits.active,proof.approval.effective)
  const changes=await admin.ui('audit?q='+account.account)
  for(const k of ['account.enable','account.disable'])assert.equal(changes.filter(v=>v.action===k).length,1)
  proof.access={disabled:403,staleSession:401,staleGuest:404,reauthorized:true}
  pass('停用后页面自行退出，旧会话和执行令牌失效，启用并重新登录后工作区数据与额度保留')
}
async function release(){
  for(const id of [child,sid]){
    const item=row(tenant,id)
    await item.getByRole('button',{name:/^更多操作 /}).click()
    await tenant.getByRole('menuitem',{name:'释放',exact:true}).click()
    await ok(await submit(tenant,'释放','/sandboxes/'+id))
    await item.waitFor({state:'hidden'})
  }
  await nav(tenant,'存储卷')
  await click(row(tenant,volume.name),'删除')
  await ok(await submit(tenant,'删除','/console/volumes/'+volume.id))
  await text(tenant,'暂无存储卷')
  const usage=(await own('quota')).usage
  for(const key of ['sessions','active','memoryMB','volumes','snapshots'])assert.equal(usage[key],0,key)
  proof.released=true
}
async function billing(){
  // 先结清所有分段。运行中读取两次账单会自然产生时间差，无法核对两端是否完全一致。
  await nav(tenant,'概览')
  await click(tenant,'成本中心')
  await text(tenant,'费用试算')
  await click(tenant,'分段明细')
  await text(row(tenant,sid),'运行')
  const bill=await download(tenant,'导出明细')
  const parts=bill.details
  assert.ok(parts.every(r=>r.team===team.id&&r.until!=null))
  for(const memoryMB of [256,384])assert.ok(parts.some(r=>r.sid===sid&&r.kind==='running'&&r.memoryMB===memoryMB))
  assert.ok(parts.some(r=>r.sid===child&&r.kind==='running'))
  assert.ok(parts.some(r=>r.kind==='volume'&&r.bytes===32*1048576))
  assert.ok(bill.usage.estimatedCny>0)
  assert.ok(Math.abs(parts.reduce((n,r)=>n+r.estimatedCny,0)-bill.usage.estimatedCny)<1e-8)
  await nav(second,'用量对账')
  await click(second,'筛选用量')
  await field(dialog(second),'工作区 ID').fill(team.id)
  await click(dialog(second),'应用')
  await text(second,'工作区 ID '+team.id)
  await click(second,'分段明细')
  await text(row(second,sid),'运行')
  const ledger=await download(second,'导出明细')
  assert.deepEqual(ledger.usage,bill.usage)
  assert.deepEqual(ledger.details,parts)
  proof.usage={segments:parts.length,estimatedCny:bill.usage.estimatedCny,matched:true}
  pass('资源释放后逐段核对租户与管理端账单，含变配前后、克隆与独立卷，两端金额一致')
}

async function otherDecisions(){
  const limit=(await own('quota')).limits.concurrency
  for(const [status,result] of [['rejected','已驳回'],['withdrawn','已撤回']]){
    await click(tenant,'配额用量')
    await click(tenant,'申请调整并发请求')
    await field(dialog(tenant),'申请后的配额').fill(String(limit+1))
    await field(dialog(tenant),'申请原因').fill('短时并发测试')
    const app=await ok(await submit(tenant,'提交申请','/console/applications'))
    await click(tenant,'申请记录')
    await search(tenant,app.id)
    const item=row(tenant,'并发请求')
    await text(item,'待审批')
    if(status==='rejected'){
      await field(second,'申请状态').selectOption('pending')
      await search(second,app.id)
      await click(second,'刷新')
      await click(row(second,teamName),'审批')
      await field(dialog(second),'处理方式').selectOption('rejected')
      await field(dialog(second),'审批意见').fill('请附峰值窗口')
      await ok(await submit(second,'提交审批','/admin/api/applications/'+app.id))
      await click(tenant,'刷新')
    }else{
      await click(item,'查看与撤回')
      await ok(await submit(tenant,'撤回申请','/console/applications/'+app.id+'/withdraw'))
    }
    await text(item,result)
    await click(item,'详情')
    await text(dialog(tenant),status==='rejected'?'请附峰值窗口':'用户撤回')
    await click(dialog(tenant),'关闭')
    assert.equal((await own('quota')).limits.concurrency,limit)
    assert.equal((await admin.ui('audit?q='+app.id)).filter(a=>a.action==='quota.'+status).length,1)
  }
  pass('驳回和撤回后原因可见，账号并发额度不变')
}

try{
  smtp.listen(Number(env.OPENSANDBOX_TEST_SMTP),'127.0.0.1')
  await once(smtp,'listening')
  const executablePath=[env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
  browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-dev-shm-usage']})
  await setup()
  await compete()
  await otherDecisions()
  const {rid,sdkGeneration}=await refuse()
  const incident=await investigate(rid,sdkGeneration)
  await visibility(rid,incident)
  await recover(incident)
  await mount()
  await fork()
  await reauthorize()
  await release()
  await billing()
  save('ack-governance',proof)
}finally{
  await browser?.close()
  smtp.close()
  await Promise.all([admin.logout(),viewer.logout()])
}
