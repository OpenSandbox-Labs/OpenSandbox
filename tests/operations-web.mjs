import { chromium } from 'playwright-core'
import { existsSync, readFileSync } from 'node:fs'
import { request, root, assert, until } from './runtime.mjs'

export async function exerciseConsole({rid,alarm,node,ops,privateValue}){
  const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
  const browser=await chromium.launch({executablePath,headless:true,args:['--disable-background-networking','--disable-sync','--disable-default-apps','--disable-extensions','--disable-gpu']})
  const faults=[]
  const button=(p,name)=>p.getByRole('button',{name,exact:true})
  const dialogue=p=>p.getByRole('dialog').last()
  const text=(p,name)=>p.getByText(name,{exact:true}).first().waitFor()
  const history='/admin/audit?tab=requests&q='+rid
  const launch=async role=>{
    const p=await browser.newPage({viewport:{width:1440,height:880},locale:'zh-CN'})
    p.setDefaultTimeout(10000)
    await p.route('**/*',route=>{
      const url=new URL(route.request().url())
      return url.origin===root||['blob:','data:'].includes(url.protocol)?route.continue():route.abort()
    })
    p.on('pageerror',e=>faults.push(e.name))
    p.on('response',r=>{if(r.status()>=400)faults.push(r.status()+' '+new URL(r.url()).pathname)})
    const key=readFileSync(process.env.OPENSANDBOX_STATE+'/admin.key','utf8').trim()
    const {ticket}=await request('/admin/tickets',{'x-admin-key':key},{role,operator:'web'})
    await p.goto(root+history+'#login='+ticket)
    await button(p,'POST /console/sandboxes/:id/tool').click()
    await text(dialogue(p),'请求详情')
    return p
  }
  try {
    const p=await launch('ops')
    await button(dialogue(p),'导出证据').click()
    await button(dialogue(p),'取消').click()
    await button(dialogue(p),'导出证据').click()
    await dialogue(p).getByLabel('操作原因').fill('OPS-01')
    const [file]=await Promise.all([p.waitForEvent('download'),button(dialogue(p),'导出').click()])
    const buf=[]
    for await (const b of await file.createReadStream())buf.push(b)
    const raw=Buffer.concat(buf).toString()
    assert.equal(JSON.parse(raw).request.rid,rid)
    assert.ok(!raw.includes(privateValue))
    await button(dialogue(p),'进程调度').click()
    const row=p.getByRole('row').filter({hasText:node})
    const edit=()=>button(row,'更多操作').click().then(()=>p.getByRole('menuitem',{name:'进程设置'}).click())
    await edit()
    await dialogue(p).getByLabel('调度状态').selectOption('paused')
    await button(dialogue(p),'取消').click()
    assert.equal(await p.getByRole('searchbox').inputValue(),node)
    for(const mode of ['paused','ready']){
      await edit()
      await dialogue(p).getByLabel('调度状态').selectOption(mode)
      await dialogue(p).getByLabel('操作原因').fill('OPS-02')
      await button(dialogue(p),'保存').click()
      await text(row,mode==='paused'?'暂停调度':'允许调度')
      await until(async()=> (await ops('pools'))[0].nodes[0].mode===mode,'策略回读')
    }

    await p.goto(root+'/admin/incidents?q='+alarm)
    await button(p,'详情').click()
    await text(dialogue(p),'交班')
    await text(dialogue(p),'恢复通知')
    assert.ok(await p.evaluate(()=>document.body.scrollWidth<=window.innerWidth))
    await button(dialogue(p),'关闭').click()
    assert.equal(await p.getByRole('searchbox').inputValue(),alarm)
    await p.goto(root+'/admin/mailer')
    await text(p,'访问邮件服务需要平台管理员权限。')
    assert.equal(await button(p,'配置发件邮箱').count(),0)
    await button(p,'返回首页').click()
    await p.waitForURL(root+'/admin/overview')
    // 固定事件样本只验证展示，真实变配由 local-elastic 验收。
    await p.route('**/admin/api/events?*',route=>route.fulfill({json:[
      {action:'local_autoscale',state:'running',category:'normal',rid,ts:Date.now()/1000}
    ]}))
    await p.goto(root+'/admin/audit?tab=events')
    await button(p,'自动调整规格').click()
    await dialogue(p).getByText(/local_autoscale/).waitFor()
    const viewer=await launch('viewer')
    await text(dialogue(viewer),'关联事件')
    assert.equal(await button(viewer,'导出证据').count(),0)
    assert.equal(await button(viewer,'导出').count(),0)
    assert.deepEqual(faults,[])
    console.log('PASS 浏览器请求追踪、单次证据导出、执行进程停调恢复、交班详情及只读边界')
  } finally {
    await browser.close()
  }
}
