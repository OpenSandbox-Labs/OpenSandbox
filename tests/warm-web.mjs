import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { assert, client, request, root, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'', /^opensandbox_test_[a-f0-9]{12}$/)
const user=await client()
const name='warm-'+randomUUID().slice(0,8)
const min={cpuCount:.5,memoryMB:512}, max={cpuCount:1,memoryMB:1024}
const template=await user.ui('templates',{name,...min})
const path='templates/'+template.id
const status=()=>user.ui(path+'/prewarm')
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-gpu']})
try {
  const page=await browser.newPage({viewport:{width:1280,height:900},locale:'zh-CN'})
  page.setDefaultTimeout(12000)
  await page.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
  const errors=[]
  page.on('pageerror',e=>errors.push(e.name))
  page.on('response',r=>{if(r.status()>=500)errors.push(r.status())})
  const {ticket}=await request('/ops/tickets',{'x-api-key':user.opts.apiKey},{})
  await page.goto(root+'/sandbox/templates#login='+ticket)
  const dialog=page.locator('dialog[open]').last()
  const open=async(label='设置预热')=>{
    await page.getByRole('searchbox').fill(name)
    await page.getByRole('button',{name:label,exact:true}).click()
  }
  const toggle=label=>dialog.getByText(label,{exact:true}).click()
  const save=async()=>{
    await dialog.getByRole('button',{name:'保存',exact:true}).click()
    await dialog.waitFor({state:'hidden'})
  }
  await open()
  await toggle('启用空白实例预热')
  const cpu=dialog.getByLabel('CPU 上限（核）'), memory=dialog.getByLabel('内存上限（MiB）')
  assert.equal(await cpu.count(),0)
  await toggle('为自动弹性实例预热')
  await cpu.fill('0.25')
  assert.equal(await cpu.evaluate(el=>el.validity.rangeUnderflow),true)
  await cpu.fill('1')
  await memory.fill('1024')
  assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
  await save()
  await until(async()=> (await status()).idle===1,'弹性空闲实例就绪')
  assert.deepEqual((await status()).rule.autoscaling,{min,max})
  // 刷新后再打开，避免把前端暂存的输入误判为规则回显。
  await page.reload()
  await open('已开启')
  assert.equal(await cpu.inputValue(),'1')
  assert.equal(await memory.inputValue(),'1024')
  await toggle('为自动弹性实例预热')
  assert.equal(await memory.count(),0)
  await save()
  await until(async()=>{const s=await status();return s.rule&&!s.rule.autoscaling&&s.idle===1},'切回固定规格')
  await open('已开启')
  await toggle('按近期创建量补池')
  const history=dialog.getByLabel('历史窗口数')
  await history.fill('13')
  assert.equal(await history.evaluate(el=>el.validity.rangeOverflow),true)
  await history.fill('3')
  await toggle('预测周期性需求')
  const period=dialog.getByLabel('预测周期（秒）')
  await period.fill('90')
  assert.equal(await period.evaluate(el=>el.validity.rangeUnderflow),true)
  await period.fill('3600')
  await save()
  assert.equal((await status()).rule.predictionPeriodSeconds,3600)
  assert.equal((await status()).rule.historyWindows,3)
  await page.reload()
  await open('已开启')
  assert.equal(await period.inputValue(),'3600')
  assert.equal(await history.inputValue(),'3')
  await toggle('启用空白实例预热')
  await save()
  await until(async()=>{const s=await status();return !s.rule&&s.idle===0},'停用预热')
  assert.deepEqual(errors,[])
  console.log('PASS 桌面弹性预热：下界校验、保存、刷新回显、改回固定规格、停用')
} finally {
  await browser.close()
  await user.ui(path,undefined,'DELETE')
  await user.logout()
}
