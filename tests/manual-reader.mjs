import {chromium} from 'playwright-core'
import {existsSync, readFileSync, writeFileSync, mkdtempSync, unlinkSync, rmdirSync} from 'node:fs'
import {resolve} from 'node:path'
import {pathToFileURL} from 'node:url'
import assert from 'node:assert/strict'

// 固定必备主题，避免手册漏页后测试基线也随之变化。
const topics=[
  'compat','keys','qos','quota','create','new','connect',
  'list','kill','pause','timeout','env','metadata','git',
  'market','template','build','pool','commands','run','stream',
  'background','pty','stop','files','read','transfer','stat',
  'watch','code','run-code','contexts','results','analysis','code-stream',
  'languages','charts','http','custom-domain','private','network','audit',
  'headers','credential-limits','update-network','install','auth','cli-kill','cli-run',
  'storage-errors','append-volume','snapshot','monitor','events','log-config','cost'
]
assert.equal(new Set(topics).size,56)
const browser=await chromium.launch({executablePath:[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium'].find(p=>p&&existsSync(p))})
const temp=mkdtempSync(resolve('tests/.reader-'))
const standalone=resolve(temp,'offline.html')
writeFileSync(standalone, readFileSync('web/manual.html','utf8').replace(/<a id="back".*?<\/a>/,'').replace('<script src="/assets/manual.js"></script>',()=>'<script>'+readFileSync('web/manual.js','utf8')+'</script>'))
process.on('exit',()=>{unlinkSync(standalone);rmdirSync(temp)})
const errors=[], articles=new Map()
try {
  for(const offline of [false,true]){
    const page=await browser.newPage({locale:"zh-CN",viewport:{width:1440,height:900},permissions:['clipboard-read','clipboard-write']})
    page.setDefaultTimeout(4000)
    page.on('pageerror',e=>errors.push(e.message))
    // 用真实发布文件隔离验证阅读，不依赖控制台登录态或运行中的服务。
    if(!offline)await page.route('http://localhost/**',r=>r.fulfill({path:r.request().url().endsWith('locale.js')?'web/locale.js':r.request().url().endsWith('.js')?'web/manual.js':'web/manual.html'}))
    await page.goto(offline?pathToFileURL(standalone).href:'http://localhost/help')
    const nav=page.locator('nav a')
    const ids=await nav.evaluateAll(as=>as.map(a=>a.hash.slice(1)))
    assert.equal(new Set(ids).size,83)
    for(const id of topics)assert.ok(ids.includes(id),id)
    assert.deepEqual(await page.locator('nav details').filter({has:page.locator('summary:text-is("凭证注入")')}).last().locator('a').allTextContents(),['自带凭证注入','凭证使用限制'])
    assert.doesNotMatch(await page.locator('body').textContent(),/阿里云|AgenticFS|JuiceFS|M2M OAuth 注入|托管凭证注入|用户委托 OAuth 注入/)
    await page.locator('#fold').click()
    assert.equal(await page.locator('nav details[open]').count(),0)
    let anchors=0
    for(const link of await nav.all()){
      await link.evaluate(a=>{for(let d=a.closest('details');d;d=d.parentElement.closest('details'))d.open=true})
      await link.click()
      const hash=await link.getAttribute('href')
      const article=page.locator(hash+':visible')
      const title=await article.locator('h1').innerText()
      assert.equal(title,await link.innerText())
      assert.equal(await page.locator('article:visible').count(),1)
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),hash)
      await article.locator('.markdown').click()
      const md=await page.evaluate(()=>navigator.clipboard.readText())
      assert.ok(md.startsWith('# '+title+'\n\n'),hash)
      const sections=await article.locator('h2').allTextContents()
      assert.deepEqual(await page.locator('#toc a').allTextContents(),sections)
      for(const section of sections)assert.ok(md.includes(section),hash+' '+section)
      if(offline)assert.equal(md,articles.get(hash))
      else articles.set(hash,md)
      if(sections.length){
        await page.locator('#toc a').last().click()
        await page.waitForFunction(h=>location.hash===h,hash+'/'+(sections.length-1))
        anchors++
      }
    }
    console.log({offline,anchors,articles:articles.size})
    const search=page.getByRole('searchbox')
    for(const [term,id] of [['自带凭证注入','headers'],['quickstart.mjs','sdk']]){
      await search.fill(term)
      // 筛选时收到上一节的锚点跳转，输入内容和匹配结果应保留。
      await search.focus()
      await page.evaluate(()=>window.dispatchEvent(new HashChangeEvent('hashchange')))
      assert.equal(await search.inputValue(),term)
      await search.press('Enter')
      await page.locator('#'+id+':visible').waitFor()
    }
    await search.fill('无此词条zz999')
    await page.locator('#empty:visible').waitFor()
    await search.press('Escape')
    assert.equal(await page.locator('nav a:not([hidden])').count(),83)
    await page.locator('#toc a').last().click()
    const url=page.url()
    await page.reload()
    await page.locator('#sdk:visible').waitFor()
    assert.equal(page.url(),url)
    await page.close()
  }
  assert.deepEqual(errors,[])
  console.log('PASS 56 个对照主题、双版本全文复制、目录、搜索和锚点')
} finally {await browser.close()}
