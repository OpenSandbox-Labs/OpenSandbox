// 在启用自动弹性的隔离 测试环境中，从租户控制台真实创建并核对实例。
import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { assert, client, root, request } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client()
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath})
const policy={min:{cpuCount:.5,memoryMB:256},max:{cpuCount:1,memoryMB:512}}
let sid
try {
  const page=await browser.newPage({viewport:{width:1280,height:900},locale:'zh-CN'})
  page.setDefaultTimeout(15000)
  const errors=[]
  page.on('pageerror',e=>errors.push(e.name))
  await page.route('**/*',r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
  const {ticket}=await request('/ops/tickets',{'x-api-key':owner.opts.apiKey},{})
  await page.goto(root+'/sandbox/instances#login='+ticket)
  const button=(scope,name)=>scope.getByRole('button',{name,exact:true})
  await button(page,'创建沙箱').click()
  const dialog=page.locator('dialog[open]').last()
  const field=label=>dialog.getByLabel(label,{exact:true})
  await field('CPU（核）').waitFor()
  assert.equal(await field('CPU 上限（核）').count(),0)
  await dialog.getByText('按负载自动调整 CPU 和内存',{exact:true}).click()
  await field('CPU 下限（核）').fill('0.5')
  await field('内存下限（MiB）').fill('256')
  for(const [label,invalid,valid] of [['CPU 上限（核）',['0.25','0.6','16.25'],'1'],['内存上限（MiB）',['255','256.5','32769'],'512']]){
    for(const value of invalid){
      await field(label).fill(value)
      assert.equal(await field(label).evaluate(el=>el.validity.valid),false,label+' '+value)
    }
    await field(label).fill(valid)
  }
  const result=page.waitForResponse(r=>r.url()===root+'/sandboxes'&&r.request().method()==='POST',{timeout:240000})
  await button(dialog,'创建沙箱').click()
  const response=await result
  assert.ok(response.ok(),'创建失败 HTTP '+response.status())
  sid=(await response.json()).sandboxID
  assert.ok(sid)
  const body=response.request().postDataJSON()
  assert.deepEqual(body.autoscaling,policy)
  assert.deepEqual({cpuCount:body.cpuCount,memoryMB:body.memoryMB},policy.min)
  const row=await owner.ui('sandboxes/'+sid)
  assert.deepEqual(row.autoscaling.min,policy.min)
  assert.deepEqual(row.autoscaling.max,policy.max)
  await dialog.waitFor({state:'hidden'})
  await page.getByRole('searchbox').fill(sid)
  await button(page,'更多操作 '+sid).click()
  await page.getByRole('menuitem',{name:'续期'}).waitFor()
  assert.equal(await page.getByRole('menuitem',{name:'调整规格'}).count(),0)
  await page.keyboard.press('Escape')
  await button(page,sid).click()
  for(const label of ['自动弹性下限','0.5 核 · 256 MiB','配额上限','1 核 · 512 MiB','当前用量','实际生效']){
    await dialog.getByText(label,{exact:true}).first().waitFor()
  }
  assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
  assert.deepEqual(errors,[])
  console.log('PASS 自动弹性创建、上下限校验、规格回读、配额展示与手动变配限制')
}finally{
  await browser.close()
  if(sid)await owner.remove(sid)
  await owner.logout()
}
