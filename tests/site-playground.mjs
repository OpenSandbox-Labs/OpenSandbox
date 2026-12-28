import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { chromium } from 'playwright-core'

let requests = 0
const server = createServer(async (req,res) => {
  if (req.url === '/probe') requests++
  const name = req.url === '/' ? 'index.html' : req.url.slice(1)
  if (!/^[\w.-]+$/.test(name)) return res.writeHead(404).end()
  try {
    const bytes = await readFile(new URL('../site/'+name,import.meta.url))
    res.setHeader('Content-Type',name.endsWith('.js')?'text/javascript':name.endsWith('.css')?'text/css':'text/html')
    res.end(bytes)
  } catch { res.writeHead(404).end() }
})
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
let browser
try {
  browser = await chromium.launch({channel:process.env.CHROME_CHANNEL || 'chrome'})
  const page = await browser.newPage({permissions:['clipboard-read','clipboard-write']})
  page.setDefaultTimeout(5000)
  const url = 'http://127.0.0.1:'+server.address().port
  await page.goto(url+'/#playground')
  // 在单栏和双栏的切换点检查文档入口，避免导航把 GitHub 链接挤出屏幕。
  for (const width of [390, 740, 741, 768, 1024, 1366]) {
    await page.setViewportSize({width, height: 850})
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `Overflow at ${width}px`)
  }
  // 用户会直接粘贴首页命令，复制结果应与手册一致，包括换行和 shell 运算符。
  await page.getByRole('button', {name: 'E2B SDK', exact: true}).click()
  await page.click('.copy')
  await page.locator('.copy').filter({hasText: 'Copied'}).waitFor()
  const commands = await page.evaluate(() => navigator.clipboard.readText())
  const guide = await readFile(new URL('../docs/quickstart.md', import.meta.url), 'utf8')
  const script = commands.replace(/^#.*\n/, '')
  assert.ok(script.includes('node quickstart.mjs') && guide.includes('```bash\n' + script + '\n```'))
  const input = page.locator('#source')
  const sample = await input.inputValue()
  async function run(code,expected) {
    await input.fill(code)
    await page.click('#run')
    await page.locator('#result').filter({hasText:expected}).waitFor()
  }
  await run(sample,'Total: 260')
  await run('console.log(self.origin, typeof document, typeof parent, typeof localStorage)', 'null undefined undefined undefined')
  await run(`fetch('${url}/probe').catch(()=>console.log('blocked'))`,'blocked')
  assert.equal(requests,0)
  await run('console.log("x".repeat(6000))','Output truncated')
  assert.ok((await page.innerText('#result')).length < 4120)
  await run('while(true){}','Timed out')
  await page.click('#run')
  await page.click('#reset')
  await page.getByText('Ready',{exact:true}).waitFor()
  assert.equal(await input.inputValue(),sample)
  await run('console.log(7*6)','42')
  await page.click('#playground summary')
  await page.click('#copy-sdk')
  await page.getByText('Copied',{exact:true}).waitFor()
  assert.match(await page.evaluate(()=>navigator.clipboard.readText()),/runCode\("console.log\(7\*6\)"/)
  console.log('Playground passed')
} finally {
  await browser?.close()
  server.close()
}
