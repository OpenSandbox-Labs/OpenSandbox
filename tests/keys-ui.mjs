import {chromium} from 'playwright-core'
import {existsSync} from 'node:fs'
import {assert,root} from './runtime.mjs'

// 验收真实租户页面。一次性调试密钥只在弹窗内展示，不进入页面历史或持久化存储。
export async function verifyKeyUi(alice,sid){
  assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
  assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
  const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(s=>s&&existsSync(s))
  const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-default-apps','--disable-extensions','--disable-gpu']})
  const errors=[]
  const title='限定调试范围验收'
  try{
    const page=await browser.newPage({viewport:{width:1340,height:850},locale:'zh-CN'})
    page.setDefaultTimeout(9000)
    page.on('pageerror',e=>errors.push(e.name))
    page.on('response',r=>{if(!r.ok())errors.push(r.status())})
    await page.route('**/*',r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
    const button=(p,name)=>p.getByRole('button',{name,exact:true})
    const row=text=>page.getByRole('row').filter({hasText:text}).first()
    const modal=page.getByRole('dialog').last()
    const checkWidth=async()=>assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth&&
      [...document.querySelectorAll('dialog[open]')].every(el=>el.scrollWidth<=el.clientWidth+1)))
    const {ticket}=await alice.api('/ops/tickets',{})
    await page.goto(root+'/sandbox/instances#login='+ticket)
    await button(page,'更多操作 '+sid).click()
    await page.getByRole('menuitem',{name:'临时调试'}).click()
    await modal.getByRole('combobox',{name:'有效期'}).selectOption('300')
    const [signed]=await Promise.all([
      page.waitForResponse(r=>r.url().endsWith('/'+sid+'/debug-key')),
      button(modal,'签发').click(),
    ])
    const issuedID=(await signed.json()).id
    assert.ok(issuedID)
    await modal.getByText('保存调试密钥',{exact:true}).waitFor()
    assert.ok(await modal.evaluate(el=>/e2b_[a-f0-9]{60}/.test(el.innerText)))
    await button(modal,'已保存').click()
    await page.getByRole('link',{name:'API Keys'}).click()
    const debug=row(issuedID)
    assert.ok(await page.evaluate(()=>!/e2b_[a-f0-9]{60}/.test(document.body.innerText)))
    await button(debug,'撤销').click()
    await button(modal,'撤销').click()
    await debug.waitFor({state:'hidden'})

    await button(page,'创建 API Key').click()
    await modal.getByLabel('用途').fill(title)
    await modal.getByRole('combobox',{name:'权限范围'}).selectOption('sandbox')
    await modal.getByRole('combobox',{name:'沙箱'}).selectOption(sid)
    await modal.getByText('预览端口',{exact:true}).click()
    await modal.getByRole('textbox',{name:'预览端口'}).fill('8000, 8080')
    await checkWidth()
    await button(modal,'创建').click()
    await button(modal,'已保存').click()
    await row(title).waitFor()
    await checkWidth()
    const record=(await alice.ui('keys')).find(k=>k.description===title)
    assert.deepEqual(record.policy,{actions:['read','preview'],sandboxID:sid,previewPorts:[8000,8080]})
    await button(row(title),'修改').click()
    assert.equal(await modal.getByRole('combobox',{name:'沙箱'}).inputValue(),sid)
    await button(modal,'取消').click()
    await button(page,'账号菜单').click()
    await page.getByRole('menuitem',{name:'退出登录'}).click()
    await page.getByRole('heading',{name:'登录 OpenSandbox'}).waitFor()
    await page.goBack()
    await page.getByRole('heading',{name:'登录 OpenSandbox'}).waitFor()
    assert.ok(await page.evaluate(()=>!sessionStorage.getItem('opensandbox.tenant')&&
      !/e2b_[a-f0-9]{60}/.test([document.body.innerText,location.href,JSON.stringify(localStorage),JSON.stringify(sessionStorage)].join(' '))))
    assert.deepEqual(errors,[])
    console.log('PASS Chromium 临时签发与撤销、授权及回显、退出后历史与缓存不恢复访问')
  }finally{
    await browser.close()
    for(const k of await alice.ui('keys'))if(k.description===title)await alice.ui('keys/'+k.id,null,'DELETE')
  }
}
