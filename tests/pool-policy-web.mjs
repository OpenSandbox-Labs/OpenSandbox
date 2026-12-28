// 在隔离命名空间验证两个池各自保存策略，以及租户实际落池。
import {chromium} from 'playwright-core'
import {randomUUID} from "node:crypto"
import {existsSync,readFileSync} from 'node:fs'
import {assert,client,request,root} from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const admin=await client('admin'),tenant=await client()
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath})
const button=(p,name)=>p.getByRole('button',{name,exact:true})
const problems=[]
const pageFor=async path=>{
  const p=await browser.newPage({viewport:{width:1440,height:900},locale:'zh-CN'})
  p.setDefaultTimeout(15000)
  p.on('pageerror',e=>problems.push(e.name))
  await p.route('**/*',r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
  await p.goto(root+path)
  return p
}
const pools=()=>admin.ui('pools')
let second,sid,original
try {
  original=(await pools()).find(r=>r.id==='pool-local')
  assert.ok(original?.overcommit)
  // 新池无在线进程，用户可看到该池但不能选择它。
  second=(await admin.ui('pools',{kind:'gvisor',name:'Web-'+randomUUID()})).id
  const key=readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()
  const {ticket}=await request('/admin/tickets',{'x-admin-key':key},{role:'admin',operator:'pool-web'})
  const page=await pageFor('/admin/pools?tab=pools#login='+ticket)
  const dialog=page.getByRole('dialog').last()
  const policy={cpu:2.5,memory:1.25,disk:1.5}
  const field=k=>dialog.getByLabel(({cpu:'CPU',memory:'内存',disk:'磁盘'})[k]+' 超卖比',{exact:true})
  const observe={mode:'observe',triggerPercent:89,stopPercent:76,maxConcurrent:2,cooldownSeconds:480,pauseOnNoTarget:false}
  const edit=async(id,values,pressurePolicy)=>{
    await page.getByRole('searchbox').fill(id)
    const row=page.getByRole('row').filter({hasText:id})
    await button(row,'更多操作').click()
    await page.getByRole('menuitem',{name:'资源池设置'}).click()
    const protection=dialog.getByLabel('内存压力保护')
    if(id===second){
      await button(dialog,'使用建议超卖比 · 2 / 1.5 / 1.2').click()
      for(const [k,v] of Object.entries({cpu:2,memory:1.5,disk:1.2}))assert.equal(await field(k).inputValue(),String(v))
      await protection.selectOption('off')
      assert.equal(await dialog.getByLabel('触发水位（%）').count(),0)
      await protection.selectOption('observe')
      const trigger=dialog.getByLabel('触发水位（%）'),stop=dialog.getByLabel('解除水位（%）')
      await trigger.fill('91')
      assert.ok(await trigger.evaluate(e=>e.validity.rangeOverflow))
      await trigger.fill('89')
      await stop.fill('89')
      assert.ok(await stop.evaluate(e=>e.validity.rangeOverflow))
      await stop.fill('76')
      await dialog.getByLabel('并发迁移上限').fill('2')
      await dialog.getByLabel('冷却期（秒）').fill('480')
      await dialog.getByText('无迁移目标时暂停空闲实例',{exact:true}).click()
    }else{
      assert.equal(await protection.inputValue(),original.pressurePolicy.mode)
    }
    for(const [k,value] of Object.entries(values)){
      await field(k).fill(k==='cpu'?'17':'5')
      assert.equal(await field(k).evaluate(e=>e.validity.rangeOverflow),true)
      await field(k).fill(String(value))
    }
    await dialog.getByLabel('操作原因').fill('多池超卖验收')
    const result=page.waitForResponse(r=>r.request().method()==='PATCH'&&r.url().endsWith('/pools/'+id))
    await button(dialog,'保存').click()
    const saved=await (await result).json()
    assert.deepEqual(saved.overcommit,values)
    assert.deepEqual(saved.pressurePolicy,pressurePolicy)
    await dialog.waitFor({state:'hidden'})
  }
  const standby={cpu:3,memory:2,disk:1}
  await edit(second,standby,observe)
  await edit(original.id,policy,original.pressurePolicy)
  const rows=await pools()
  assert.deepEqual(rows.find(r=>r.id===second).overcommit,standby)
  const live=rows.find(r=>r.id===original.id)
  assert.deepEqual(live.overcommit,policy)
  assert.deepEqual(rows.find(r=>r.id===second).pressurePolicy,observe)
  assert.deepEqual(live.pressurePolicy,original.pressurePolicy)
  await button(page,'执行进程').click()
  const worker=live.nodes.find(n=>n.online)
  assert.ok(worker)
  await button(page,worker.id).click()
  for(const title of ['压力阶段','压力原因','生效超卖比','已承诺量','迁入预留','剩余资源','预计可新增实例','共享节省','近 24 小时净回收','压力处置记录']){
    await dialog.getByText(title,{exact:true}).waitFor()
  }
  for(const [key,label] of [['sharedBytes','共享节省'],['reclaimedBytes','近 24 小时净回收']]){
    if(worker[key]==null)assert.equal(await dialog.getByText(label,{exact:true}).locator('..').locator('dd').innerText(),'—')
  }
  await button(dialog,'关闭').click()
  for(const [k,dimension] of [['cpuCount','cpu'],['memoryMB','memory'],['diskSizeMB','disk']]){
    // 压力下的生效比例可低于管理员上限，逐节点折算后再汇总。
    const expected=live.nodes.filter(n=>n.online).reduce((total,n)=>{
      const ratio=n.effectiveOvercommit[dimension]
      assert.ok(ratio>=1&&ratio<=policy[dimension])
      return total+n.limits[k]*ratio
    },0)
    assert.ok(Math.abs(live.capacity[k]-expected)<1e-6)
  }
  const login=await request('/ops/tickets',{'x-api-key':tenant.opts.apiKey},{})
  const customer=await pageFor('/sandbox/instances#login='+login.ticket)
  await button(customer,'创建沙箱').click()
  const form=customer.getByRole('dialog').last()
  const pick=form.getByRole('combobox',{name:'资源池',exact:true})
  assert.equal(await pick.inputValue(),'')
  const offline=pick.locator('option[value="'+second+'"]')
  assert.equal(await offline.isDisabled(),true)
  assert.ok((await offline.textContent()).includes("暂不可用"))
  await pick.selectOption(original.id)
  const created=customer.waitForResponse(r=>r.url().endsWith('/sandboxes')&&r.request().method()==='POST',{timeout:180000})
  await button(form,'创建沙箱').click()
  const response=await created
  assert.equal(response.status(),201)
  const item=await response.json()
  sid=item.sandboxID
  assert.equal(response.request().postDataJSON().poolID,original.id)
  assert.equal(item.pool,original.id)
  assert.equal((await tenant.api('/sandboxes/'+sid)).pool,original.id)
  assert.deepEqual(problems,[])
  console.log('PASS 管理端独立超卖比、容量折算、内存压力策略与节点成本、离线池禁选、租户指定资源池创建与回读')
} finally {
  await browser.close()
  try {
    if(sid)await tenant.remove(sid)
  } finally {
    try {
      if(original?.overcommit)await admin.ui('pools/'+original.id,{reason:'还原验收配置',overcommit:original.overcommit,pressurePolicy:original.pressurePolicy},'PATCH')
    } finally {
      if(second)await admin.ui('pools/'+second,{reason:'清理验收池'},'DELETE')
      await Promise.all([admin.logout(),tenant.logout()])
    }
  }
}
