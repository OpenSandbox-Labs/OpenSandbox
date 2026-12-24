// 真实控制台登录并切换语言，确认只替换界面文本，手册往返不丢会话。
import {chromium} from 'playwright-core'
import {assert, client, root} from './runtime.mjs'
const browser=await chromium.launch({executablePath:process.env.OPENSANDBOX_CHROME})
try {
  for(const locale of ['zh-CN','zh-TW','en-US','fr-FR']){
    const zh=locale.startsWith('zh'), lang=zh?'zh-CN':'en'
    const page=await browser.newPage({locale,viewport:{width:1440,height:960}})
    const errors=[]
    page.on('pageerror', e=>errors.push(e.message))
    page.setDefaultTimeout(10000)
    await page.goto(root)
    await page.getByRole('heading',{name:zh?'登录智能体沙箱':'Sign in to Agent Sandbox'}).waitFor()
    assert.equal(await page.locator('html').getAttribute('lang'),lang)
    for(const admin of [false,true]){
      const account=await client(admin?'admin':'demo')
      await page.evaluate(([key,value])=>sessionStorage.setItem(key,value),[admin?'opensandbox.operations':'opensandbox.tenant',account.login['x-opensandbox-session']])
      await page.goto(root+(admin?'/admin/overview':'/sandbox/instances'))
      const nav=page.locator('nav:visible').first()
      await nav.waitFor()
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
        await page.getByRole('button',{name:zh?'用户手册':'User guide',exact:true}).click()
        await page.waitForURL(root+(zh?'/help':'/help/en'))
        await page.locator('article:visible h1').waitFor()
        assert.equal(await page.locator('nav a').count(),83)
        if(!zh)assert.doesNotMatch(await page.locator('main').textContent(),/[\u3400-\u9fff]/)
        await page.evaluate(()=>{location.hash='headers'})
        await page.locator('#headers:visible').waitFor()
        await page.locator('#language').click()
        await page.waitForURL(root+(zh?'/help/en':'/help')+'#headers')
        await page.locator('#headers:visible').waitFor()
        await page.locator('#back').click()
        await page.waitForURL(original)
        await nav.waitFor()
        assert.equal(await page.locator('html').getAttribute('lang'),zh?'en':'zh-CN')
        await page.getByRole('button',{name:zh?'简体中文':'English',exact:true}).click()
        await page.locator('html[lang="'+lang+'"] nav').first().waitFor()
      }
      assert.equal(await page.locator('html').getAttribute('lang'),lang)
      await account.logout()
    }
    assert.deepEqual(errors,[])
    console.log('PASS browser locale',locale,lang)
    await page.close()
  }
} finally {await browser.close()}
