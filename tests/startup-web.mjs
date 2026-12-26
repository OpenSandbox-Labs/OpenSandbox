// 在隔离测试环境真实创建实例，对照 API 验证两种语言的单实例阶段耗时。
import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { assert, client, root, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'', /^opensandbox_test_[a-f0-9]{12}$/)
const user=await client()
const name='startup-'+randomUUID().slice(0,8)
const template=await user.ui('templates',{name,cpuCount:0.5})
const path='templates/'+template.id
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-gpu']})
const errors=[]
async function inspect(layer,locale) {
  const {sandboxID:sid}=await user.api('/sandboxes',{templateID:template.id,metadata:{name}})
  try {
    const {startup:s}=await user.api('/sandboxes/'+sid)
    assert.equal(s.layer,layer)
    assert.deepEqual(Object.keys(s.stagesMs).sort(),['environment','image','mounts','runtime'])
    const values=Object.values(s.stagesMs)
    assert.ok([...values,s.queueMs].every(n=>Number.isInteger(n)&&n>=0))
    assert.equal(values.reduce((a,b)=>a+b),s.workerMs)
    const page=await browser.newPage({locale,viewport:{width:1280,height:900}})
    page.setDefaultTimeout(12000)
    page.on('pageerror',e=>errors.push(e.name))
    await page.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
    const {ticket}=await user.api('/ops/tickets',{})
    await page.goto(root+'/sandbox/instances#login='+ticket)
    await page.getByRole('button',{name,exact:true}).click()
    const dialog=page.locator('dialog[open]').last()
    const zh=locale==='zh-CN'
    const stages=dialog.getByRole('region',{name:zh?'启动阶段':'Startup stages'})
    const ms=n=>n.toLocaleString(locale)+' ms'
    await stages.getByText((zh?'实例锁等待 ':'Instance lock wait ')+ms(s.queueMs),{exact:true}).waitFor()
    const check=async (label,value)=>{
      const term=dialog.locator('dt').filter({hasText:new RegExp('^'+label+'$')})
      assert.equal(await term.locator('xpath=following-sibling::dd[1]').innerText(),value)
    }
    await check(zh?'预热池':'Prewarm pool',zh?'未命中':'Hit')
    await check(zh?'执行端启动耗时':'Worker startup time',ms(s.workerMs))
    const labels=zh?['镜像准备','存储卷挂载','环境准备','运行时启动']:['Image preparation','Volume mounting','Environment setup','Readiness and initialization']
    for(const [i,key] of ['image','mounts','environment','runtime'].entries())await check(labels[i],ms(s.stagesMs[key]))
    if(layer==='warm')await stages.getByText('Prewarming (separate) '+ms(s.prewarmMs),{exact:true}).waitFor()
    assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
    await page.close()
  } finally { await user.remove(sid) }
}
try {
  await inspect('image','zh-CN')
  await user.ui(path+'/prewarm',{minIdle:0,maxIdle:1,ttlSeconds:60})
  await until(async()=> (await user.ui(path+'/prewarm')).idle===1,'预热就绪')
  await inspect('warm','en-US')
  assert.deepEqual(errors,[])
  console.log('PASS 中文镜像启动、英文预热命中、实例锁等待、分段及总耗时与 API 一致')
} finally {
  await browser.close()
  await user.ui(path,undefined,'DELETE')
  await user.logout()
}
