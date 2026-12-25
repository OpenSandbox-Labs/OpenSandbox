// 剪贴板只接收公开示例。登录票据一次性使用，新建的验收密钥仅通过子进程环境传递。
import { chmodSync,chownSync,copyFileSync,existsSync,mkdirSync,mkdtempSync,readdirSync,readFileSync,rmSync,writeFileSync } from 'node:fs'
import { randomBytes,randomInt } from 'node:crypto'
import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { join } from 'node:path'
import { chromium } from 'playwright-core'
import { assert,client,request,root,until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const a=await client()
const name='connect-'+randomBytes(6).toString('hex')
const me=await a.ui('me')
const current=me.teams.find(t=>t.id===me.team)
const second=await a.ui('teams',{name:name+'-space'})
const uid=randomInt(500000,200000000)
const tmp=mkdtempSync('/tmp/opensandbox-access-')
const seen=[a.opts.apiKey,a.login['x-opensandbox-session']]
const safe=text=>assert.ok(!seen.some(v=>text.includes(v))&&!/envdAccessToken|trafficAccessToken|e2b_[0-9a-f]{60}/.test(text),'样例或输出中出现凭据')
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser=await chromium.launch({headless:true,executablePath,args:['--disable-background-networking','--disable-sync','--disable-default-apps','--disable-extensions','--disable-gpu']})
const p=await browser.newPage({viewport:{width:1440,height:960},locale:'zh-CN',permissions:['clipboard-read','clipboard-write']})
const dialog=p.getByRole('dialog').last()
const errors=[]
const urls=[]
let key,limited,sid
const button=(where,name)=>where.getByRole('button',{name,exact:true})
const click=(where,name)=>button(where,name).click()
const text=(where,name)=>where.getByText(name,{exact:true}).first().waitFor()
const nav=name=>p.getByRole('link',{name,exact:true}).click()
const find=p.getByRole('searchbox')
const status=p.getByLabel('密钥状态')
const keyVisible=()=>text(p,name)
async function copy(action){
  const snippet=dialog.locator('pre').nth(action==='复制安装命令'?0:-1)
  const displayed=await snippet.textContent()
  safe(displayed)
  await click(dialog,action)
  const copied=await until(async()=>p.evaluate(async source=>{
    const value=await navigator.clipboard.readText()
    return value===source?value:null
  },displayed),'复制与显示的示例一致',5)
  assert.equal(copied,displayed)
  return copied
}
async function switchTo(label){
  await click(p,'切换工作区')
  await p.getByRole('menuitem',{name:label,exact:true}).click()
  await button(p,'切换工作区').filter({hasText:label}).waitFor()
}
async function verifyFilters(){
  await keyVisible()
  assert.equal(await find.inputValue(),name)
  assert.equal(await status.inputValue(),'enabled')
  assert.ok(!p.url().includes(name))
}
// 用空目录及无特权用户执行页面原文。安装阶段不继承环境凭据，不复用仓库 node_modules。
async function example(kind,install,code,secret){
  const cwd=join(tmp,kind)
  mkdirSync(cwd,{mode:0o700})
  chownSync(cwd,uid,uid)
  assert.deepEqual(readdirSync(cwd),[])
  const env={PATH:tmp+':/usr/bin:/bin',HOME:cwd,LANG:'C.UTF-8',npm_config_audit:'false',npm_config_fund:'false',npm_config_fetch_retries:'1'}
  async function run(command,withKey=false){
    const args=['--reuid='+uid,'--regid='+uid,'--clear-groups','--no-new-privs','/bin/bash','-c',command]
    const result=await promisify(execFile)('/usr/bin/setpriv',args,{cwd,env:withKey?{...env,E2B_API_KEY:secret}:env,timeout:120000})
      .then(v=>({...v,code:0})).catch(e=>e)
    safe(result.stdout+result.stderr)
    if(result.code!==0){
      const reason=result.stderr.match(/(?:Error: |npm error code |"reason":")([^\n"]{1,80})/)?.[1]
      throw new Error(kind+' '+(withKey?'运行':'安装')+'失败 '+result.code+' '+(reason||''))
    }
    return result.stdout.trim()
  }
  if(install){
    assert.match(install,/^env -u E2B_API_KEY npm install --prefix \. --ignore-scripts --save-exact [\w@ ./-]+$/)
    await run(install)
    const versions=kind==='js'?{'@e2b/code-interpreter':'2.8.3',e2b:'2.55.0'}:{'@modelcontextprotocol/sdk':'1.32.2'}
    for(const [dep,version] of Object.entries(versions)){
      assert.equal(JSON.parse(readFileSync(join(cwd,'node_modules',dep,'package.json'))).version,version)
    }
    const entry=join(cwd,'example.mjs')
    writeFileSync(entry,code,{mode:0o600})
    chownSync(entry,uid,uid)
  }
  const output=await run(install?'node example.mjs':code,true)
  if(kind==='js')assert.equal(output,'0 42')
  if(kind==='cli'){
    const responses=output.split('\n').map(s=>JSON.parse(s))
    assert.ok(responses.every(r=>r.requestID))
    assert.ok(responses.some(r=>r.data?.exitCode===0&&r.data?.stdout==='42\n'))
  }
  if(kind==='mcp')assert.equal(output,"[ 'sandbox_list' ]")
  assert.equal((await a.ui('sandboxes')).length,0,'样例未释放沙箱')
  console.log('PASS '+kind+' · 以无特权用户在空目录执行控制台原样示例')
}
try {
  chmodSync(tmp,0o711)
  for(const [src,bin] of [[process.execPath,'node'],['client/target/debug/opensandboxctl','opensandboxctl']]){
    copyFileSync(src,join(tmp,bin))
    chmodSync(join(tmp,bin),0o755)
  }
  p.setDefaultTimeout(15000)
  p.on('pageerror',e=>errors.push(e.name))
  p.on('request',req=>urls.push(req.url()))
  await p.route('**/*',route=>new URL(route.request().url()).origin===root?route.continue():route.abort())
  const {ticket}=await request('/ops/tickets',{'x-api-key':a.opts.apiKey},{})
  await p.goto(root+'/sandbox/instances#login='+ticket)
  await text(p,'暂无沙箱实例')
  await click(p,'接入示例')
  await click(dialog,'管理 API Keys')
  await text(p,'暂无 API Key')
  await click(p,'接入示例')
  await click(dialog,'创建 API Key')
  await dialog.getByLabel('用途').fill(name)
  const saved=p.waitForResponse(r=>r.url()===root+'/console/keys'&&r.request().method()==='POST')
  await click(dialog,'创建')
  key=await (await saved).json()
  assert.ok(key.secret)
  seen.push(key.secret)
  await click(dialog,'已保存')
  await keyVisible()
  limited=await a.ui('keys',{description:name+'-mcp',mcpTools:['sandbox_list']})
  seen.push(limited.secret)
  await click(p,'接入示例')
  const permissions=dialog.getByLabel('查看密钥权限')
  await permissions.selectOption(key.id)
  await text(dialog,root)
  await text(dialog,'沙箱读写、命令执行和 MCP · 不可使用密文')
  const js=[await copy('复制安装命令'),await copy('复制示例')]
  await click(dialog,'Rust CLI')
  const cli=await copy('复制示例')

  await permissions.selectOption(limited.id)
  await text(dialog,root+'/mcp')
  await text(dialog,'仅 MCP · sandbox_list · 不可使用密文')
  assert.equal(await button(dialog,'E2B JS').count(),0)
  assert.ok(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth+1))
  const mcp=[await copy('复制安装命令'),await copy('复制示例')]
  safe(await dialog.textContent())
  await click(dialog,'关闭')
  await example('js',...js,key.secret)
  await example('cli',null,cli,key.secret)
  await example('mcp',...mcp,limited.secret)
  console.log('PASS 空态直达接入、创建密钥、桌面权限和复制、SDK 连接与文件命令')
  await find.fill(name)
  await status.selectOption('enabled')
  await p.reload()
  await verifyFilters()

  await nav('事件中心')
  await p.getByRole('heading',{name:'事件中心'}).waitFor()
  await p.goBack()
  await verifyFilters()
  await p.route('**/console/keys',route=>route.abort('connectionfailed'),{times:1})
  await click(p,'刷新')
  await button(p,'重试').waitFor()
  assert.equal(await p.getByText(name,{exact:true}).count(),0)
  await click(p,'重试')
  await verifyFilters()
  await p.route('**/console/me',route=>route.abort('connectionfailed'),{times:1})
  await p.reload()
  await button(p,'重新连接').waitFor()
  assert.equal(await p.getByText(name,{exact:true}).count(),0)
  await click(p,'重新连接')
  await verifyFilters()
  console.log('PASS 列表刷新与历史返回保留筛选，读取或身份请求断网时收起旧数据并重连')
  // 真实读取请求形成多页请求历史，验证数据异步加载后的分页和双向滚动恢复。
  for(let i=0;i<22;i++)await a.api('/sandboxes')
  await nav('事件中心')
  await click(p,'请求记录')
  await p.getByLabel('执行结果').selectOption('success')

  await click(p,'下一页')
  const panel=p.locator('main [data-list="requests"]')
  const position=()=>panel.evaluate(t=>[t.scrollLeft,t.closest('main').scrollTop])
  // 在普通桌面窗口校验真实存在的滚动距离，列宽足够时不强制制造横向滚动。
  await panel.evaluate(async t=>{
    t.scrollLeft=132
    t.closest('main').scrollTop=112
    await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
  })
  const before=await position()
  assert.deepEqual(before,await panel.evaluate(t=>{
    const main=t.closest('main')
    return [Math.min(132,t.scrollWidth-t.clientWidth),Math.min(112,main.scrollHeight-main.clientHeight)]
  }))
  await p.reload()
  await panel.waitFor()
  assert.equal(await p.getByLabel('执行结果').inputValue(),'success')
  assert.ok(await button(p,'上一页').isEnabled())
  assert.deepEqual(await position(),before)

  await nav('配额管理')
  await p.getByLabel('配额范围').selectOption(me.team)
  await find.fill('运行中沙箱')
  await p.reload()
  assert.equal(await p.getByLabel('配额范围').inputValue(),me.team)
  assert.equal(await find.inputValue(),'运行中沙箱')
  await p.getByLabel('配额范围').selectOption('')
  await find.fill('')
  await click(p,'申请调整并发请求')
  await dialog.getByLabel('申请原因').fill(name)
  await click(dialog,'提交申请')
  await click(p,'申请记录')
  await click(p,'查看与撤回')
  await click(dialog,'撤回申请')
  await p.getByLabel('申请状态').selectOption('withdrawn')
  await p.getByRole('row').filter({hasText:'并发请求'}).getByText('已撤回').waitFor()
  await p.reload()
  assert.equal(await p.getByLabel('申请状态').inputValue(),'withdrawn')
  assert.ok((await a.ui('applications')).some(row=>row.status==='withdrawn'&&row.reason===name))
  await nav('监控告警')
  await click(p,'告警规则')
  await click(p,'新建告警规则')
  await dialog.getByLabel('规则名称').fill(name)
  await click(dialog,'创建')
  await keyVisible()
  await p.reload()
  await keyVisible()
  await click(p.getByRole('row').filter({hasText:name}),'删除')
  await click(dialog,'删除')
  await text(p,'尚未配置告警规则')
  assert.ok(!(await a.ui('rules')).some(row=>row.name===name))
  console.log('PASS 配额申请、撤回和历史回读，告警规则新建、刷新与删除')
  await nav('概览')
  await click(p,'成本中心')
  await p.getByLabel('计量时段').selectOption('3600')
  await click(p,'按实例')
  await p.reload()
  assert.equal(await p.getByLabel('计量时段').inputValue(),'3600')
  assert.equal(await button(p,'按实例').getAttribute('aria-pressed'),'true')
  console.log('PASS 多页请求历史刷新后恢复页码和滚动位置，配额与成本筛选保留')
  await nav('API Keys')
  await find.fill(name)
  await status.selectOption('enabled')
  await verifyFilters()
  // 延迟交付一次旧工作区的真实未授权响应，不能清空已切换工作区的会话。
  let release,oldStatus
  const gate=new Promise(resolve=>{release=resolve})
  await p.route('**/console/keys',async route=>{
    const response=await route.fetch({headers:{'x-opensandbox-session':'expired-test'}})
    oldStatus=response.status()
    await gate
    await route.fulfill({response})
  },{times:1})
  await click(p,'刷新')
  assert.equal(await until(()=>oldStatus,'旧工作区授权检查'),401)
  await switchTo(second.name)
  await text(p,'暂无沙箱实例')
  const delivered=p.waitForResponse(r=>r.url()===root+'/console/keys'&&r.status()===401)
  release()
  await delivered
  await p.goBack()
  await text(p,'暂无 API Key')
  assert.equal(await find.inputValue(),'')
  assert.equal(await status.inputValue(),'')
  assert.equal(await p.getByText(name,{exact:true}).count(),0)
  await p.reload()
  await text(p,'暂无 API Key')
  await switchTo(current.name)
  await text(p,'暂无沙箱实例')
  // 第一次由真实服务完成创建后断开回包。原弹框再次提交应返回同一实例。
  await p.route(root+'/sandboxes',async route=>{
    const response=await route.fetch()
    if(response.ok())sid=(await response.json()).sandboxID
    await route.abort('connectionfailed')
  },{times:1})
  await click(p,'创建沙箱')
  await dialog.getByLabel('实例名称').fill(name)
  await click(dialog,'创建沙箱')
  await text(dialog,'未收到操作结果，可在此处用相同参数重试')
  assert.ok(sid)
  await click(dialog,'创建沙箱')
  await dialog.waitFor({state:'hidden'})
  await keyVisible()
  assert.deepEqual((await a.ui('sandboxes')).map(row=>row.sandboxID),[sid])
  console.log('PASS 真实创建完成后断开回包，原位重试仅交付同一实例')
  await find.fill(name)
  await p.getByLabel('实例状态').selectOption('running')
  await p.getByLabel('筛选沙箱模板').selectOption('base')
  await p.reload()
  await click(p,'更多操作 '+name)
  await p.getByRole('menuitem',{name:'关联事件'}).click()
  await p.getByRole('heading',{name:'事件中心'}).waitFor()
  assert.equal(await find.inputValue(),sid)
  await p.goBack()
  await keyVisible()
  assert.equal(await find.inputValue(),name)
  assert.equal(await p.getByLabel('实例状态').inputValue(),'running')
  assert.equal(await p.getByLabel('筛选沙箱模板').inputValue(),'base')
  console.log('PASS 切换工作区和回退不串数据，实例搜索、状态、模板与关联事件回跳')
  await a.remove(sid)
  sid=null
  // 真正撤销浏览器持有的登录态，验证下一次请求不再展示旧表格。只回传 HTTP 状态。
  const logout=await p.evaluate(async()=> (await fetch('/ops/login',{method:'DELETE',headers:{'X-OpenSandbox-Session':sessionStorage.getItem('opensandbox.tenant')}})).status)
  assert.ok(logout>=200&&logout<300)
  await click(p,'刷新')
  await text(p,'登录 OpenSandbox')
  assert.equal(await p.getByText(name,{exact:true}).count(),0)
  safe(urls.join('\n')+p.url())
  assert.deepEqual(errors,[])
  console.log('PASS 登录过期清除旧内容，地址及复制示例不含密钥')
} finally {
  await browser.close()
  rmSync(tmp,{recursive:true,force:true})
  if(sid)await a.remove(sid)
  for(const k of [key,limited])if(k?.id)await a.ui('keys/'+k.id,undefined,'DELETE')
  await a.logout()
}
