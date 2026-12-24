// 仅供浏览器沙箱中的普通命令身份运行。独立 Chromium 不连接控制台浏览器，也不读取其会话资料。
const fs = require('node:fs')
const assert = require('node:assert/strict')
assert.equal(process.platform,'linux')
assert.equal(process.getuid(),1000)
assert.ok(fs.existsSync('/bin/opensandbox-guest'))
const {chromium} = require('/opt/browser/playwright-core')
const url='http://127.0.0.1:8000/playwright.html'
fs.writeFileSync('public/playwright.html',`<!doctype html><meta charset=utf-8>
  <label>报告名称 <input id=report></label><button>导出</button>
  <script>
   document.querySelector("button").onclick=()=>{
    const link=document.createElement("a")
    const data=document.querySelector("input").value
    link.href=URL.createObjectURL(new Blob([data]))
    link.download="result.txt"
    link.click()
   }
  </script>`,{flag:'wx'})
;(async()=>{
  const browser=await chromium.launch({
    executablePath:'/opt/browser/chrome-headless-shell',headless:true,timeout:7000,
    args:['--single-process','--no-zygote','--disable-gpu','--disable-software-rasterizer']
  })
  try {
    const context=await browser.newContext({locale:'zh-CN',viewport:{width:720,height:480},serviceWorkers:'block'})
    await context.route('**/*',r=>r.request().url()===url?r.continue():r.abort())
    const page=await context.newPage()
    page.setDefaultTimeout(3000)
    await page.goto(url)
    await page.getByLabel('报告名称').fill('工作盘报告')
    const pending=page.waitForEvent('download')
    await page.getByRole('button',{name:'导出'}).click()
    await (await pending).saveAs('downloads/playwright.txt')
    const image=await page.screenshot({path:'playwright.png'})
    assert.equal(image.readUInt32BE(16),720)
    assert.equal(image.readUInt32BE(20),480)
    assert.equal(fs.readFileSync('downloads/playwright.txt','utf8'),'工作盘报告')
    console.log('playwright-ok')
  } finally {
    await browser.close()
  }
})().catch(e=>{console.error(e);process.exitCode=1})
