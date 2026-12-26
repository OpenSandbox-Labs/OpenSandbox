// 仅在独立测试空间调整导入策略。分片直连真实对象存储，暂停第二片以稳定触发取消。
import {chromium} from 'playwright-core'
import {randomUUID} from 'node:crypto'
import {existsSync,readFileSync} from 'node:fs'
import {assert,client,request,root,until} from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const admin=await client('admin'),tenant=await client()
const team=(await tenant.ui('me')).team
const base='import-policy',scope=base+'?team='+encodeURIComponent(team)
const original=await admin.ui(base)
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath})
const page=await browser.newPage({locale:'zh-CN',viewport:{width:1440,height:900}})
page.setDefaultTimeout(20000)
const errors=[]
page.on('pageerror',e=>errors.push(e.name))
const dialog=page.locator('dialog[open]').last()
const click=(ctx,name)=>ctx.getByRole('button',{name,exact:true}).click()
const save=async(path,method='PUT')=>{
  const result=page.waitForResponse(r=>r.url()===root+'/admin/api/'+path&&r.request().method()===method)
  await click(dialog,'保存')
  assert.ok((await result).ok())
}
try{
  const key=readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()
  const login=await request('/admin/tickets',{'x-admin-key':key},{role:'admin',operator:'import-web'})
  await page.goto(root+'/admin/accounts#login='+login.ticket)
  await click(page,'全局导入策略')
  await dialog.getByLabel('每日导入数').fill('27')
  await save(base)
  assert.equal((await tenant.ui('template-imports')).policy.daily,27)
  const account=(await admin.ui('accounts')).find(r=>r.teams.some(t=>t.id===team))
  await page.getByRole('searchbox').fill(account.id)
  await click(page.getByRole('row').filter({hasText:account.login}),'配额详情')
  await click(dialog,'工作区')
  const edit=()=>click(dialog.getByRole('row').filter({hasText:team}),'导入策略')
  await edit()
  await dialog.getByLabel('每日导入数').fill('23')
  await save(scope)
  assert.equal((await tenant.ui('template-imports')).policy.daily,23)
  await edit()
  await dialog.getByText('恢复全局策略',{exact:true}).click()
  await save(scope,'DELETE')
  assert.equal((await tenant.ui('template-imports')).policy.daily,27)
  const {ticket}=await request('/ops/tickets',{'x-api-key':tenant.opts.apiKey},{})
  await page.goto(root+'/sandbox/templates#login='+ticket)
  await click(page,'Docker 镜像')
  const origin=process.env.OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT
  // 在调用 fetch 前挂起第二片，让浏览器原生发送文件和处理跨域预检。
  await page.evaluate(origin=>{
    const send=window.fetch
    window.parts=0
    window.fetch=async(url,options)=>{
      if(options?.method==='PUT'&&new URL(url,location.href).origin===origin&&++window.parts===2){
        await new Promise((_,reject)=>options.signal.addEventListener('abort',()=>reject(options.signal.reason),{once:true}))
      }
      return send(url,options)
    }
  },origin)
  page.on('request',async req=>{
    if(req.method()==='PUT'&&new URL(req.url()).origin===origin){
      const headers=await req.allHeaders()
      if(headers['x-opensandbox-session']||headers['x-opensandbox-team']||headers.cookie)errors.push('credential')
    }
  })
  await click(dialog,'导入镜像')
  await dialog.getByLabel('模板名称').fill('abort-'+randomUUID().slice(0,8))
  await click(dialog,'本地归档')
  await dialog.locator('input[type=file]').setInputFiles({name:'test.tar',mimeType:'application/x-tar',buffer:Buffer.alloc(17*1024**2)})
  await click(dialog,'创建模板')
  await dialog.locator('progress[value="16777216"]').waitFor()
  await until(()=>page.evaluate(()=>window.parts===2),'等待第二个分片')
  const aborted=page.waitForResponse(r=>r.request().method()==='DELETE'&&r.url().includes('/template-imports/uploads/'))
  await click(dialog,'取消上传')
  assert.ok((await aborted).ok())
  await dialog.getByText('上传已取消').waitFor()
  // 小型无效归档也应先完成直传再进入异步导入，归档格式由 Worker 检查。
  await dialog.getByLabel('模板名称').fill('complete-'+randomUUID().slice(0,8))
  await dialog.locator('input[type=file]').setInputFiles({name:'broken.tar',mimeType:'application/x-tar',buffer:Buffer.from('invalid')})
  const finished=page.waitForResponse(r=>r.request().method()==='POST'&&r.url().endsWith('/complete'))
  await click(dialog,'创建模板')
  assert.ok((await finished).ok())
  await dialog.getByText('导入日志').waitFor()
  assert.equal(await page.evaluate(()=>window.parts),3)
  assert.deepEqual(errors,[])
  console.log('PASS 全局与工作区导入策略保存、恢复继承、真实分片直传进度、取消与完成')
}finally{
  await browser.close()
  await admin.ui(scope,undefined,'DELETE')
  await admin.ui(base,original,'PUT')
  await tenant.logout()
  await admin.logout()
}
