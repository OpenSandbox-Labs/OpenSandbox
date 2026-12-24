import { randomBytes } from 'node:crypto'
import { existsSync,readFileSync } from 'node:fs'
import { chromium } from 'playwright-core'
import { client,root,assert } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const me=await client()
const name='file-ui-'+randomBytes(5).toString('hex')
const {sandboxID:sid}=await me.api('/sandboxes',{metadata:{name},idleSeconds:300})
const exe=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
let browser
try{
  const {ticket}=await me.api('/ops/tickets',{})
  browser=await chromium.launch({executablePath:exe,args:['--no-sandbox','--disable-dev-shm-usage'],headless:true})
  const page=await browser.newPage({viewport:{width:1440,height:920},locale:'zh-CN'})
  page.setDefaultTimeout(10000)
  await page.route('**/*',r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
  const errors=[]
  page.on('pageerror',e=>errors.push(e.name))
  const dialog=page.getByRole('dialog').last()
  const btn=(name,area=dialog)=>area.getByRole('button',{name,exact:true}).click()
  const row=name=>dialog.getByRole('row').filter({hasText:name})
  const action=async(file,name)=>{
    await btn('文件操作 '+file)
    await page.getByRole('menuitem',{name,exact:true}).click()
  }
  await page.goto(root+'/sandbox/instances#login='+ticket)
  await btn('工具',page.getByRole('row').filter({hasText:name}))
  await btn('文件管理')
  await btn('新建文件')
  await dialog.getByLabel('文件路径').fill('/home/user/report.txt')
  await dialog.getByLabel('文件内容').fill('passed')
  await btn('保存')
  await action('report.txt','修改权限')
  await dialog.getByLabel('权限（八进制）').fill('640')
  await btn('保存')
  await row('report.txt').getByText('-rw-r-----').waitFor()
  await action('report.txt','创建下载链接')
  await btn('创建链接')
  const text=await dialog.getByText(/^http:\/\//).first().innerText()
  const url=new URL(text)
  assert.equal(url.origin,root)
  assert.equal(await (await fetch(url)).text(),'passed')
  await btn('关闭')
  await btn('文件链接')
  await btn('撤销',row('report.txt'))
  await btn('撤销')
  await dialog.getByText('暂无有效链接').waitFor()
  assert.equal((await fetch(url)).status,404)
  await btn('关闭')
  const data=randomBytes(1024*1024+999)
  await dialog.getByLabel('选择文件').setInputFiles({name:'large.bin',mimeType:'application/octet-stream',buffer:data})
  await row('large.bin').waitFor()
  const download=async area=>{
    const pending=page.waitForEvent('download')
    await btn('下载',area)
    const result=await pending
    assert.ok(readFileSync(await result.path()).equals(data))
  }
  await download(row('large.bin'))

  await action('large.bin','导出交付物')
  await btn('导出')
  await row('large.bin').getByText(sid).waitFor()
  await btn('关闭')
  await btn('关闭')
  await me.remove(sid)
  await btn('交付物',page)
  await download(row('large.bin'))
  await btn('删除',row('large.bin'))
  await btn('删除')
  await dialog.getByText('暂无交付物').waitFor()
  assert.deepEqual(errors,[])
  console.log('PASS Chromium 桌面创建与撤销链接、权限、分段上传下载，导出与销毁后下载并删除')
} finally {
  await browser?.close()
  await me.remove(sid)
  await me.logout()
}
