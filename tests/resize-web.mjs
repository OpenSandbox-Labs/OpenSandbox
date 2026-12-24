// 在同一实例验证租户与值班侧的申请、真实生效值和操作后反馈。
import { chromium } from 'playwright-core'
import { existsSync, readFileSync } from 'node:fs'
import { assert, client, root, request, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client()
const vol=await owner.ui('volumes',{name:'resize-web',sizeMB:32})
const {sandboxID:sid}=await owner.api('/sandboxes',{timeout:300,idleSeconds:180,memoryMB:512,
  volumeMounts:[{name:vol.id,path:'/mnt/store'}]})
const path='sandboxes/'+sid
await owner.ui(path+'/tool',{type:'shell',code:'dd if=/dev/zero of=bulk bs=1M count=18 && cp bulk /mnt/store/bulk'})
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-default-apps','--disable-extensions','--disable-gpu']})
const issues=[]
try{
  for(const admin of [false,true]){
    const page=await browser.newPage({viewport:{width:1280,height:900},locale:'zh-CN'})
    page.setDefaultTimeout(10000)
    page.on('pageerror',e=>issues.push(e.name))
    page.on('response',r=>{if(r.status()>=500)issues.push(r.status())})
    await page.route('**/*',r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
    const {ticket}=admin?await request('/admin/tickets',{'x-admin-key':readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()},{role:'ops'}):
      await request('/ops/tickets',{'x-api-key':owner.opts.apiKey},{})
    await page.goto(root+(admin?'/admin/sandboxes':'/sandbox/instances')+'#login='+ticket)
    const search=page.getByRole('searchbox')
    await search.fill(sid)
    const dialog=page.locator('dialog[open]').last()
    const action=(p,name)=>p.getByRole('button',{name,exact:true}).click()
    const fit=async()=>assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1&&Array.from(el.querySelectorAll('form>div')).every(n=>n.scrollWidth<=n.clientWidth+1)))
    await action(page,'更多操作 '+sid)
    await page.getByRole('menuitem',{name:'调整规格'}).click()
    await dialog.getByText('实例试算',{exact:true}).waitFor()
    for(const label of ['可缩下界','实际生效','期望规格','当前用量']){
      await dialog.getByText(label,{exact:true}).first().waitFor()
    }
    const disk=dialog.getByLabel('工作盘（MiB）')
    assert.ok(Number(await disk.getAttribute('min'))>=19)
    await disk.fill('16')
    assert.equal(await disk.evaluate(el=>el.validity.rangeUnderflow),true)
    const target=admin?80:96
    await disk.fill(String(target))
    await dialog.getByText(admin?/每小时减少/:/每小时增加/).waitFor()
    if(admin)await dialog.getByLabel('操作原因').fill('容量调整验证')
    await fit()

    await fit()
    await action(dialog,'调整规格')
    await dialog.waitFor({state:'hidden'})
    await until(async()=> (await owner.ui(path)).actual.diskSizeMB===target,'实际工作盘生效')
    assert.equal(await search.inputValue(),sid)

    await action(page,sid)
    await dialog.getByText('最近调整 · 已生效',{exact:true}).waitFor()
    await dialog.getByText(/停顿 ≤/).waitFor()
    await fit()
    if(!admin){
      await action(dialog,'关闭')
      await page.goto(root+'/sandbox/volumes')
      await action(page,'调整容量')
      await dialog.getByText(/存储卷试算/).waitFor()
      const capacity=dialog.getByLabel('容量（MiB）')
      assert.ok(Number(await capacity.getAttribute('min'))>=19)
      await capacity.fill('48')
      await action(dialog,'调整容量')
      await dialog.waitFor({state:'hidden'})
      assert.equal((await owner.ui('volumes/'+vol.id)).actualMB,48)
    }
    await page.close()
  }
  assert.deepEqual(issues,[])
  console.log('PASS 双端变配界面 · 缩容下界、预估差价、操作原因、实际生效、停顿')
}finally{
  await browser.close()
  await owner.remove(sid)
  await owner.ui('volumes/'+vol.id,undefined,'DELETE')
  await owner.logout()
}
