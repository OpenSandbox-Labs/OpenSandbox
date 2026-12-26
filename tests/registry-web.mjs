// 与 registry.mjs 共用独立回归空间；通过真实桌面浏览器操作，不替换任何 API 响应。
import { chromium } from 'playwright-core'
import { randomUUID } from 'node:crypto'
import { existsSync } from 'node:fs'
import { assert, client, request, root, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client()
const path = 'template-imports'
const name = 'web-' + randomUUID().slice(0,8)
const password = randomUUID()
const executablePath = [process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium'].find(p=>p&&existsSync(p))
const browser = await chromium.launch({headless:true,executablePath})
const errors = []
const credential = async ()=>(await owner.ui(path)).credentials.find(r=>r.name===name)
try {
  for(const locale of ['zh-CN','en-US']){
    const zh=locale==='zh-CN'
    const page=await browser.newPage({viewport:{width:1440,height:900},locale})
    page.setDefaultTimeout(15000)
    page.on('pageerror',e=>errors.push(e.name))
    await page.route('**/*',r=>{
      const req=r.request(),url=new URL(req.url())
      const part=req.method()==='PUT'&&url.origin===process.env.OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT&&url.searchParams.has('uploadId')
      return url.origin===root||part?r.continue():r.abort()
    })
    const {ticket}=await request('/ops/tickets',{'x-api-key':owner.opts.apiKey},{})
    await page.goto(root+'/sandbox/templates#login='+ticket)
    const click=(ctx,name)=>ctx.getByRole('button',{name,exact:true}).click()
    const dialog=page.locator('dialog[open]').last()
    await click(page,zh?'Docker 镜像':'Docker images')
    if(!zh){
      await click(dialog,'Import image')
      await dialog.getByLabel('Image reference').waitFor()
      await click(dialog,'Local archive')
      await dialog.locator('input[type=file]').waitFor()
      await page.close()
      continue
    }
    await click(dialog,'仓库凭证')
    await click(dialog,'添加凭证')
    await dialog.getByLabel('凭证名称').fill(name)
    await dialog.getByLabel('用户名').fill('test')
    await dialog.getByLabel('密码或访问令牌').fill(password)
    await click(dialog,'保存')
    await dialog.getByText(name,{exact:true}).waitFor()
    assert.ok(await credential())
    assert.ok(!(await dialog.innerText()).includes(password))
    await click(dialog.locator('tr').filter({hasText:name}),'删除')
    await dialog.locator('button[type=submit]').click()
    await until(async()=>!(await credential()),'删除仓库凭证')
    await click(dialog,'导入记录')
    await click(dialog,'导入镜像')
    await dialog.getByLabel('模板名称').fill(name)
    await dialog.getByLabel('镜像地址').fill('alpine:latest')
    await dialog.getByText('标签变化时自动重建').waitFor()
    await dialog.getByLabel('镜像地址').fill('alpine@sha256:'+'a'.repeat(64))
    await dialog.getByText('标签变化时自动重建').waitFor({state:'hidden'})
    await click(dialog,'本地归档')
    await dialog.locator('input[type=file]').setInputFiles({name:'broken.tar',mimeType:'application/x-tar',buffer:Buffer.from('invalid')})
    await click(dialog,'创建模板')
    await dialog.getByText('导入日志').waitFor()
    await dialog.getByRole('button',{name:'重试',exact:true}).waitFor({timeout:90000})
    const job=(await owner.ui(path)).jobs.find(r=>r.name===name)
    assert.equal(job.status,'failed')
    assert.ok(!job.templateID)
    await page.close()
  }
  assert.deepEqual(errors,[])
  console.log('PASS 中英文镜像导入、凭证增删及脱敏、固定摘要禁用跟踪、归档失败和重试入口')
} finally {
  await browser.close()
  const leftover=await credential()
  if(leftover)await owner.ui(path+'/credentials/'+leftover.id,undefined,'DELETE')
  await owner.logout()
}
