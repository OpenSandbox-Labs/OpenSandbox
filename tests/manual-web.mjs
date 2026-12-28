import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { assert, client, root, request } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client()
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath})
try {
  const ctx=await browser.newContext({locale:"zh-CN",viewport:{width:1440,height:900}})
  const errors=[]
  ctx.on('page',p=>p.on('pageerror',e=>errors.push(e.message)))
  const page=await ctx.newPage()
  const team=await owner.ui('teams',{name:'手册验收空间',plan:'balanced'})
  const {ticket}=await request('/ops/tickets',{'x-api-key':owner.opts.apiKey},{})
  await page.goto(root+'/sandbox/instances#login='+ticket)
  const chooser=page.getByRole('button',{name:'切换工作区'})
  await chooser.click()
  await page.getByRole('menuitem',{name:team.name,exact:true}).click()
  await chooser.getByText(team.name,{exact:true}).waitFor()
  await page.getByRole('link',{name:'沙箱模板',exact:true}).click()
  const original=page.url()
  // 拦截官网请求，保证离线测试能检查原始跳转地址及来源。
  const docs='https://opensandbox-labs.github.io/OpenSandbox/docs/'
  await ctx.route('https://opensandbox-labs.github.io/**',route=>route.fulfill({contentType:'text/html',body:'<title>Docs</title>'}))
  const pending=ctx.waitForEvent('page')
  await page.getByRole('button',{name:'用户手册'}).click()
  const help=await pending
  await help.waitForURL(docs+'zh/')
  assert.equal(await help.evaluate(()=>window.opener===null && document.referrer===''),true)
  assert.equal(page.url(),original)
  await page.reload()
  await chooser.getByText(team.name,{exact:true}).waitFor()
  assert.equal(await page.getByRole('button',{name:'发送验证码'}).count(),0)
  assert.equal(await page.evaluate(()=>localStorage.getItem('opensandbox.tenant')),null)
  for(const [path,target] of [
    ['/help?token=secret#keys','zh/manual/keys.html'],
    ['/help/en#sdk','manual/sdk.html'],
    ['/manual#login=secret','zh/'],
    ['/manual.en.html?next=https://example.org#../secret',''],
    ['/manual/zh#keys?token=secret','zh/'],
  ]){
    await help.goto(root+path,{waitUntil:'commit'})
    await help.waitForURL(docs+target)
    assert.equal(await help.evaluate(()=>document.referrer),'')
  }
  // 从新标签返回同源控制台也不应继承会话，原标签的历史导航应保留工作区。
  await help.goto(root+'/sandbox/instances')
  await help.getByRole('button',{name:'发送验证码'}).waitFor()
  assert.equal(await help.evaluate(()=>sessionStorage.getItem('opensandbox.tenant')),null)
  await page.goto(root+'/help')
  await page.waitForURL(docs+'zh/')
  await page.goBack()
  await page.waitForURL(original)
  await chooser.getByText(team.name,{exact:true}).waitFor()
  await help.close()
  assert.deepEqual(errors,[])
  console.log('PASS 同标签返回控制台保留原工作区和登录态、新标签隔离、旧书签迁移及敏感参数过滤')
} finally {await browser.close();await owner.logout()}
