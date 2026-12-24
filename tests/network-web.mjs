// 在一次性工作区通过桌面控制台创建，再用相同工作区的官方 SDK 检查效果。
import {chromium} from 'playwright-core'
import {Sandbox} from 'e2b'
import {existsSync} from 'node:fs'
import {randomUUID} from 'node:crypto'
import {assert,client,root,request} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_/)
const user=await client()
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath})
let sid
try {
 const page=await browser.newPage({locale:"zh-CN",viewport:{width:1440,height:900}})
 const {ticket}=await request('/ops/tickets',{'x-api-key':user.opts.apiKey},{})
 await page.goto(root+'/sandbox/instances#login='+ticket)
 const button=(p,name)=>p.getByRole('button',{name,exact:true})
 assert.equal(await page.getByRole('link',{name:'工具授权'}).count(),0)
 await page.getByRole('link',{name:'网络管理'}).click()
 await button(page,'域名管理').click()
 await button(page,'绑定域名').waitFor()
 await button(page,'出网与凭证').click()
 await button(page,'创建沙箱').click()
 const form=page.getByRole('dialog').last()
 const field=name=>form.getByLabel(name,{exact:false}).first()
 await field('沙箱模板或快照').selectOption('base')
 await field('允许出网').waitFor()
 const marker=randomUUID()
 await field('允许出网').fill('httpbingo.org')
 await field('拒绝出网').fill('0.0.0.0/0')
 await button(form,'添加请求头').click()
 await field('注入目标').fill('httpbingo.org:443')
 await field('请求头名称').fill('X-OpenSandbox-Probe')
 await field('完整请求头值').fill(marker)
 assert.equal(await field('完整请求头值').getAttribute('type'),'password')
 const created=page.waitForResponse(r=>r.url().endsWith('/sandboxes')&&r.request().method()==='POST',{timeout:180000})
 await button(form,'创建沙箱').click()
 const res=await created
 assert.equal(res.status(),201)
 const data=await res.json()
 sid=data.sandboxID
 assert.ok(sid&&!JSON.stringify(data).includes(marker))
 assert.ok(await page.evaluate(v=>![localStorage,sessionStorage].some(s=>JSON.stringify(s).includes(v)),marker))
 const box=await Sandbox.connect(sid,user.opts)
 const result=await box.commands.run('curl -fsS --max-time 25 https://httpbingo.org/headers',{timeoutMs:30000})
 assert.ok(result.stdout.includes(marker))
 await page.getByText('httpbingo.org',{exact:true}).first().waitFor()
 await button(page,'出站审计').click()
 await page.getByText('httpbingo.org:443 200',{exact:true}).first().waitFor()
 assert.ok(!(await page.locator('body').innerText()).includes(marker))
 console.log('PASS 网络管理、域名入口、出站审计和凭证脱敏')
 console.log('PASS 桌面控制台创建、凭证遮罩、浏览器存储和创建响应无明文、E2B 连接后真实 HTTPS 注入')
}finally{
 await browser.close()
 if(sid)await user.remove(sid)
}
