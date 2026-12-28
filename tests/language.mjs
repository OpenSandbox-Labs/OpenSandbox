// 真实控制台登录并切换语言，确认只替换界面文本，官网文档跟随所选语言。
import {chromium} from 'playwright-core'
import {existsSync} from 'node:fs'
import {assert, client, root} from './runtime.mjs'
// 与 deploy/client.sh 一致，已装系统浏览器的验收机不会再下载 Playwright 的 Chromium。
const executablePath=process.env.OPENSANDBOX_CHROME || ['/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(existsSync)
const browser=await chromium.launch({executablePath})
try {
  for(const locale of ['zh-CN','zh-TW','en-US','fr-FR']){
    const zh=locale.startsWith('zh'), lang=zh?'zh-CN':'en'
    const page=await browser.newPage({locale,viewport:{width:1440,height:960}})
    const errors=[]
    page.on('pageerror', e=>errors.push(e.message))
    page.setDefaultTimeout(10000)
    await page.goto(root)
    await page.getByRole('heading',{name:zh?'登录 OpenSandbox':'Sign in to OpenSandbox'}).waitFor()
    assert.equal(await page.locator('html').getAttribute('lang'),lang)
    for(const admin of [false,true]){
      const account=await client(admin?'admin':'demo')
      await page.evaluate(([key,value])=>sessionStorage.setItem(key,value),[admin?'opensandbox.operations':'opensandbox.tenant',account.login['x-opensandbox-session']])
      await page.goto(root+(admin?'/admin/overview':'/sandbox/instances'))
      const nav=page.locator('nav:visible').first()
      await nav.waitFor()
      const brand=await page.locator('header img[alt="OpenSandbox"] + span').first().innerText()
      assert.equal(brand,admin?(zh?'OpenSandbox 运维中心':'OpenSandbox Operations'):'OpenSandbox')
      if(locale==='en-US'){
        for(const a of await nav.locator('a').all()){
          await a.click()
          await page.waitForLoadState('networkidle')
          const han=(await page.locator('body').innerText()).match(/[\u3400-\u9fff]+/g)||[]
          assert.deepEqual(han,["简体中文"],await a.getAttribute("href"))
          assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
        }
      }
      if(!admin){
        const original=page.url()
        const docs='https://opensandbox-labs.github.io/OpenSandbox/docs/'
        const ctx=page.context()
        await ctx.route('https://opensandbox-labs.github.io/**',route=>route.fulfill({contentType:'text/html',body:'<title>Docs</title>'}))
        for(const chinese of [zh,!zh]){
          const pending=ctx.waitForEvent('page')
          await page.getByRole('button',{name:chinese?'用户手册':'User guide',exact:true}).click()
          const help=await pending
          await help.waitForURL(docs+(chinese?'zh/':''))
          await help.close()
          assert.equal(page.url(),original)
          await page.getByRole('button',{name:chinese?'English':'简体中文',exact:true}).click()
          await page.locator('html[lang="'+(chinese?'en':'zh-CN')+'"] nav').first().waitFor()
        }
      }
      assert.equal(await page.locator('html').getAttribute('lang'),lang)
      await account.logout()
    }
    assert.deepEqual(errors,[])
    console.log('PASS browser locale',locale,lang)
    await page.close()
  }
} finally {await browser.close()}
