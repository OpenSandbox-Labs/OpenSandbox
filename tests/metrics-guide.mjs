// 用真实沙箱联动模板、实例和工作区，确保空筛选结果不会回退到全量统计。
import {client,assert,until,root} from './runtime.mjs'
import {existsSync} from 'node:fs'
import {chromium} from 'playwright-core'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client(),other=await client('other')
const {api,ui}=owner
const {sandboxID:sid,templateID:template}=await api('/sandboxes',{templateID:'base',idleSeconds:180})
try {
  assert.ok(template)
  const path=(id=template)=>'monitor?'+new URLSearchParams({sid,template:id,range:900})
  const d=await until(async()=>{
    const data=await ui(path())
    return data.utilization.cpu[0]!=null&&data
  },'等待运行中沙箱的第二个 CPU 采样',60)
  assert.equal(d.states.running,1)
  assert.equal(d.totals.created,1)
  assert.equal(d.totals.creates,1)
  assert.ok(Number.isFinite(d.totals.createP95))
  assert.ok(d.actions.some(r=>r.action==='create'))
  assert.equal(d.statuses.reduce((n,r)=>n+r.count,0),d.totals.requests)
  assert.equal(d.statuses.filter(r=>r.status>=200&&r.status<300).reduce((n,r)=>n+r.count,0),d.totals.success)
  for(const [avg,peak] of Object.values(d.utilization))assert.ok(Number.isFinite(avg)&&avg>=0&&peak+1e-9>=avg)
  for(const empty of [await ui(path('missing-template')),await other.ui(path())]){
    assert.equal(empty.states.total,0)
    assert.equal(empty.totals.requests,0)
    assert.equal(empty.usage.seconds,0)
    for(const field of ['statuses','samples','actions','requests'])assert.deepEqual(empty[field],[])
    assert.deepEqual(empty.utilization.cpu,[null,null])
  }
  const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
  const browser=await chromium.launch({executablePath,headless:true})
  try {
    const page=await browser.newPage({locale:"zh-CN",viewport:{width:1440,height:900}})
    page.setDefaultTimeout(15000)
    const {ticket}=await api('/ops/tickets',{})
    await page.goto(root+'/sandbox/monitor#login='+ticket)
    const templates=page.getByLabel('选择模板',{exact:true})
    const instances=page.getByLabel('选择沙箱',{exact:true})
    await templates.selectOption(template)
    const filtered=page.waitForResponse(r=>{
      const url=new URL(r.url())
      return url.pathname==='/console/monitor'&&url.searchParams.get('template')===template&&url.searchParams.get('sid')===sid&&r.ok()
    })
    await instances.selectOption(sid)
    await filtered
    for(const label of ['采样峰值','HTTP 状态码','创建 P95'])await page.getByText(label,{exact:true}).first().waitFor()
    await templates.selectOption({value:''})
    assert.equal(await instances.inputValue(),'')
  } finally {await browser.close()}
  console.log('监控筛选、租户隔离、创建延迟、状态码、资源平均与峰值、桌面联动通过')
} finally {
  await owner.remove(sid)
  await Promise.all([owner.logout(),other.logout()])
}
