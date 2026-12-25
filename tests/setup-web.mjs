// 使用固定响应验证双语向导和刷新后的明文生命周期，真实权限由 setup.mjs 验证。
import {chromium} from 'playwright-core'
import assert from 'node:assert/strict'
import {resolve} from 'node:path'
const web=resolve(process.env.OPENSANDBOX_WEB||'web')
const browser=await chromium.launch({executablePath:process.env.OPENSANDBOX_CHROME||'/usr/bin/chromium'})
try {
  for(const locale of ['zh-CN','en']){
    const page=await browser.newPage({locale})
    page.setDefaultTimeout(3500)
    let setupRequired=true
    await page.route('**/*',async route=>{
      const req=route.request(),path=new URL(req.url()).pathname
      if(path==='/admin')return route.fulfill({path:web+'/index.html'})
      if(path.startsWith('/assets/'))return route.fulfill({path:web+path.slice(7)})
      if(path==='/ops/login')return route.fulfill({json:{session:'test'}})
      if(path==='/admin/api/me')return route.fulfill({json:{role:'admin',actor:'operator/admin/test',setupRequired}})
      if(path==='/admin/api/setup'){
        assert.deepEqual(req.postDataJSON(),{email:'owner@example.org',title:'Test'})
        setupRequired=false
        return route.fulfill({json:{adminToken:'ops_fixture',apiKey:'e2b_fixture'}})
      }
      return route.fulfill({status:503,json:{}})
    })
    await page.goto('http://localhost/admin#login=test')
    await page.getByText(locale==='en'?'Set up your workspace':'初始化工作区',{exact:true}).waitFor()
    await page.locator('input[type=email]').fill('owner@example.org')
    await page.locator('input[type=text]').fill('Test')
    await page.locator('button[type=submit]').click()
    await page.getByText('ops_fixture').waitFor()
    await page.evaluate(()=>window.dispatchEvent(new Event('focus')))
    await page.getByText('e2b_fixture').waitFor()
    assert.ok(await page.evaluate(()=>![JSON.stringify(localStorage),JSON.stringify(sessionStorage)].join('').includes('_fixture')))
    await page.reload()
    await page.locator('header').first().waitFor()
    assert.ok(!(await page.locator('body').innerText()).includes('_fixture'))
    await page.close()
    console.log('PASS setup UI',locale)
  }
}finally{await browser.close()}
