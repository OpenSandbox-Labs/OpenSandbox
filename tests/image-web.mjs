import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { assert, client, request, root, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'', /^opensandbox_test_[a-f0-9]{12}$/)
const user=await client()
const name='image-'+randomUUID().slice(0,8)
const template=await user.ui('templates',{name,cpuCount:.5,memoryMB:512})
const path='templates/'+template.id
const status=()=>user.ui(path+'/image-cache')
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
let browser
try {
  browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-gpu']})
  const page=await browser.newPage({viewport:{width:1280,height:900},locale:'zh-CN'})
  page.setDefaultTimeout(15000)
  await page.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
  const errors=[]
  page.on('pageerror',e=>errors.push(e.name))
  page.on('response',r=>{if(r.status()>=500)errors.push(r.status())})
  const {ticket}=await request('/ops/tickets',{'x-api-key':user.opts.apiKey},{})
  await page.goto(root+'/sandbox/templates#login='+ticket)
  const dialog=page.locator('dialog[open]').last()
  const mode=dialog.getByLabel('预热策略')
  const replicas=dialog.getByLabel('副本数',{exact:true})
  async function open(expected){
    await page.getByRole('searchbox').fill(name)
    const row=page.getByRole('row').filter({hasText:name})
    await row.getByRole('button',{name:'镜像预热',exact:true}).click()
    assert.equal(await mode.inputValue(),expected)
    await dialog.getByText('基础镜像已随节点安装，仅校验可用性').waitFor()
    assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
  }
  await open('off')
  for(const value of ['all','replicas','smart','off']){
    await mode.selectOption(value)
    if(value==='replicas'){
      await replicas.fill('0')
      assert.ok(await replicas.evaluate(el=>el.validity.rangeUnderflow))
      await replicas.fill('1')
    }
    await dialog.getByRole('button',{name:'保存',exact:true}).click()
    await dialog.waitFor({state:'hidden'})
    assert.equal((await status()).mode,value)
    // 每次刷新后重新打开，确保展示的策略和节点来自服务端。
    await page.reload()
    await open(value)
    if(value==='all'){
      const node=await until(async()=> (await status()).nodes.find(n=>n.status==='ready'),'基础镜像节点就绪',90)
      await dialog.getByRole('row').filter({hasText:node.node}).getByText('已就绪',{exact:true}).waitFor()
    }
    if(value==='replicas')assert.equal(await replicas.inputValue(),'1')
  }
  assert.equal((await user.ui(path+'/prewarm')).rule,null)
  assert.deepEqual(errors,[])
  console.log('PASS 桌面镜像预热四种策略、节点就绪、刷新回显、未启动实例预热')
} finally {
  await browser?.close()
  await user.ui(path,undefined,'DELETE')
  await user.logout()
}
