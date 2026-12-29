import { chromium } from 'playwright-core'
import { existsSync } from 'node:fs'
import { assert,request,root,until } from './runtime.mjs'

// 使用与导入专项相同的真实产物；页面必须只让用户选择已发布的摘要。
export async function verifyCatalog(a,title,artifact){
  const name=title+'-ui'
  const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
  const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-default-apps','--disable-extensions','--disable-gpu']})
  const issues=[]
  try {
    const page=await browser.newPage({viewport:{width:1280,height:900},locale:'zh-CN'})
    page.setDefaultTimeout(12000)
    await page.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
    page.on('pageerror',e=>issues.push(e.name))
    page.on('response',r=>{if(r.status()>=500)issues.push(r.status())})
    const {ticket}=await request('/ops/tickets',{'x-api-key':a.opts.apiKey},{})
    await page.goto(root+'/sandbox/templates#login='+ticket)
    const button=name=>page.getByRole('button',{name,exact:true})
    const dialog=page.locator('dialog[open]').last()
    await button('创建模板').click()
    await dialog.getByLabel('模板名称').fill(name)
    await dialog.getByLabel('只读应用制品').selectOption(artifact.digest)
    await dialog.getByLabel('初始化命令').fill('node /app/main.cjs > result')
    await dialog.getByLabel('就绪检查').fill('test -s result')
    await button('保存并构建').click()
    const row=await until(async()=> (await a.ui('templates')).find(t=>t.name===name&&t.status==='ready'),'按摘要构建')
    assert.equal(row.artifactDigest,artifact.digest)
    await page.getByRole('searchbox').fill(name)
    await button(name).click()

    const entries=[['只读应用制品摘要',artifact.digest],...artifact.layers.map(l=>['只读 /'+l.role,l.digest])]
    for(const [label,digest] of entries){
      const field=dialog.locator('dl > div').filter({has:page.getByText(label,{exact:true})})
      await field.getByText(digest,{exact:true}).waitFor()
    }
    assert.ok(await dialog.evaluate(node=>node.scrollWidth<=node.clientWidth+1),'摘要溢出对话框')
    await button('关闭').click()
    assert.equal(await button('设置预热').count(),0)
    assert.deepEqual(issues,[])
    await a.ui('templates/'+row.id,undefined,'DELETE')
    console.log('PASS 浏览器按清单摘要选择并构建，核对只读应用制品及 /app、/deps 摘要')
  } finally {await browser.close()}
}
