// 仅在隔离验收命名空间通过租户控制台操作真实实例。浏览器只访问当前回环网关。
import { chromium } from 'playwright-core'
import { createHash, randomBytes } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync } from 'node:fs'
import { assert, client, root } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const owner=await client()
const name='batch-'+randomBytes(5).toString('hex')
const executablePath=[process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
const faults=[]
let browser,sid,vol
try{
  vol=await owner.ui('volumes',{name:'data-'+name,sizeMB:32})
  const initial=await owner.api('/sandboxes',{metadata:{name},poolID:vol.pool,timeout:1200,idleSeconds:900})
  sid=initial.sandboxID
  const info=()=>owner.ui('sandboxes/'+sid)
  const tool=body=>owner.ui('sandboxes/'+sid+'/tool',body)
  const write=(path,data)=>tool({type:'write',path,data:Buffer.from(data).toString('base64')})
  await write('run.mjs',[
    "import {readFileSync,writeFileSync,existsSync} from 'node:fs'",
    "if(existsSync('private.txt'))process.exit(8)",
    "const {count}=JSON.parse(readFileSync('input.json'))",
    "writeFileSync('result.json',JSON.stringify({count:count+1}))",
    "console.log('已计算')",
  ].join('\n'))
  await write('input.json','{"count":41}')
  await write('private.txt','仅留在父工作盘')
  const {ticket}=await owner.api('/ops/tickets',{})
  browser=await chromium.launch({executablePath,headless:true,args:['--disable-background-networking','--disable-sync','--disable-dev-shm-usage']})
  const page=await browser.newPage({viewport:{width:1440,height:920},locale:'zh-CN',timezoneId:'Asia/Shanghai'})
  page.setDefaultTimeout(15000)
  page.on('pageerror',e=>faults.push(e.name))
  page.on('response',r=>{if(r.status()>=500)faults.push(r.status()+' '+new URL(r.url()).pathname)})
  await page.route('**/*',route=>{
    const u=new URL(route.request().url())
    return u.origin===root||['data:','blob:'].includes(u.protocol)?route.continue():route.abort()
  })
  mkdirSync('.cache/screens',{recursive:true})
  await page.goto(root+'/sandbox/instances#login='+ticket)
  const search=page.getByRole('searchbox')
  await search.fill(name)
  const row=page.getByRole('row').filter({hasText:name})
  const dialog=page.getByRole('dialog').last()
  const click=(button,area=dialog)=>area.getByRole('button',{name:button,exact:true}).click()
  const menu=async label=>{
    await click('更多操作 '+name,row)
    await page.getByRole('menuitem',{name:label,exact:true}).click()
  }
  const shot=async label=>{
    assert.ok(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth+1&&d.getBoundingClientRect().right<=innerWidth&&
      Array.from(d.querySelectorAll('form>div')).every(n=>n.scrollWidth<=n.clientWidth+1)))
    await page.screenshot({path:'.cache/screens/ack-'+label+'.png',animations:'disabled'})
  }
  await click('暂停',row)
  await dialog.getByLabel('暂停模式').selectOption('light')
  await dialog.getByText(/保留计算资源并继续计费/).waitFor()
  await shot('light-sleep')
  await click('暂停')
  await row.getByText('浅休眠',{exact:true}).waitFor()
  await row.getByText(/继续计费/).waitFor()
  assert.equal(await row.getByRole('button',{name:'工具',exact:true}).count(),0)
  const state=page.getByLabel('实例状态')
  await state.selectOption('running')
  await row.waitFor({state:'hidden'})
  await state.selectOption('light')
  await click(name,row)
  await dialog.getByText(/进程已冻结/).waitFor()
  const asleep=await info()
  assert.equal(asleep.sleepMode,'light')
  assert.equal(asleep.state,'running')
  await click('关闭')
  await state.selectOption('')
  await click('唤醒',row)
  await click('唤醒')
  await row.getByText('运行中',{exact:true}).waitFor()
  const awake=await info()
  assert.equal(awake.sleepMode,undefined)
  assert.equal(awake.generation,asleep.generation)
  await click(name,row)
  await click('生命周期')
  await dialog.getByText('进入浅休眠',{exact:true}).waitFor()
  await dialog.getByText('唤醒浅休眠',{exact:true}).waitFor()
  for(const action of ['进入浅休眠','唤醒浅休眠']){
    const time=await dialog.getByRole('row').filter({hasText:action}).getByRole('cell').first().innerText()
    assert.match(time,/^\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3}$/)
  }
  await shot('events')
  await click('关闭')
  await menu('调整规格')
  await dialog.getByText('实例试算',{exact:true}).waitFor()
  // 变配面板轮询最新采样。显示的时间来自服务端样本，不能用弹窗打开时间代替。
  await dialog.getByText(/CPU 最近采样 \d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}/).waitFor({timeout:45000})
  assert.ok(Number.isFinite((await info()).actual.cpuSampledAt))
  assert.equal(await dialog.getByText('—',{exact:true}).count(),0)
  await shot('resize')
  await click('取消')
  console.log('PASS 控制台浅休眠、资源计费提示、过滤、同代唤醒、中文事件和变配用量')

  await menu('挂载存储卷')
  await dialog.getByLabel('存储卷').selectOption(vol.id)
  const cluster=(await owner.ui('me')).pools.find(p=>p.id===vol.pool).execution==='kubernetes'
  assert.equal(await dialog.getByText(/读写挂载独占整个卷.*其他实例才能挂载并读取改动/).count(),cluster?1:0)
  const target=dialog.getByLabel('挂载路径')
  assert.equal(await target.inputValue(),'/mnt/live/'+vol.name)
  await target.fill('/mnt/live/files')
  await shot('mount')
  await click('挂载')
  await dialog.waitFor({state:'hidden'})
  const mounted=await info()
  assert.equal(mounted.generation,asleep.generation)
  assert.deepEqual(mounted.volumeMounts,[{id:vol.id,path:'/mnt/live/files',readOnly:false}])
  assert.equal((await tool({type:'shell',code:'printf hello >/mnt/live/files/check && test "$(cat /mnt/live/files/check)" = hello'})).exitCode,0)
  await menu('管理存储卷')
  await dialog.getByText('/mnt/live/files',{exact:true}).waitFor()
  await dialog.getByText(vol.name,{exact:true}).waitFor()
  await dialog.getByRole('button',{name:'挂载存储卷',exact:true}).waitFor()
  await shot('manage-mounts')
  await click('关闭')
  // 文件管理与 IDE 都应保留动态卷的完整根目录，禁止继续退回 /mnt/live。
  await click('工具',row)
  for(const [tab,label] of [['文件管理','工作目录'],['IDE','项目目录']]){
    await click(tab)
    const directory=dialog.getByLabel(label,{exact:true})
    await directory.selectOption('/mnt/live/files')
    await dialog.getByText('check',{exact:true}).waitFor()
    assert.equal(await directory.inputValue(),'/mnt/live/files')
    assert.ok(await dialog.getByRole('button',{name:'上一级',exact:true}).isDisabled())
  }
  await click('关闭')
  await menu('管理存储卷')
  await click('卸载')
  await click('卸载')
  await page.getByText('存储卷已卸载',{exact:true}).waitFor()
  await dialog.getByText('未挂载',{exact:true}).waitFor()
  assert.deepEqual((await info()).volumeMounts,[])
  await click('关闭')
  console.log('PASS 运行中追加存储卷、客体读写、文件管理和 IDE 卷根目录、同一入口卸载')

  async function run(args,files){
    await menu('运行子任务')
    assert.equal(await page.getByText('存储卷已卸载',{exact:true}).count(),0)
    await dialog.getByLabel('可执行程序').fill('node')
    await dialog.getByLabel('启动参数').fill(args)
    if(files){
      await dialog.getByLabel('输入文件').fill('run.mjs\ninput.json')
      await dialog.getByLabel('取回文件').fill('result.json')
      await shot('subtask')
    }
    await click('运行')
    // 只提交一次，等待同一请求返回。启动与回收不计入用户命令时限。
    await dialog.getByText('子任务结果',{exact:true}).waitFor({timeout:305000})
    await dialog.getByText('子沙箱已回收',{exact:true}).waitFor()
  }
  await run('run.mjs',true)
  await dialog.getByText('已完成',{exact:true}).waitFor()
  await dialog.getByText(/退出码 0/).waitFor()
  await dialog.getByText(/已计算/).waitFor()
  const file=dialog.getByText(/^subtasks\/[^/]+\/result\.json$/)
  const path=await file.innerText()
  const expected='{"count":42}'
  const hash=createHash('sha256').update(expected).digest('hex')
  await dialog.getByText(hash,{exact:true}).waitFor()
  await shot('result')
  const downloaded=page.waitForEvent('download')
  await click('下载')
  const download=await downloaded
  assert.equal(download.suggestedFilename(),'result.json')
  assert.equal(readFileSync(await download.path(),'utf8'),expected)
  await write(path,'changed')
  await click('下载')
  await dialog.getByRole('alert').filter({hasText:'产物已变化'}).waitFor()
  await click('关闭')
  await run('-e\nprocess.exit(7)',false)
  await dialog.getByText('执行失败',{exact:true}).waitFor()
  await dialog.getByText(/退出码 7/).waitFor()
  assert.equal(await dialog.getByRole('button',{name:'下载',exact:true}).count(),0)
  await click('关闭')
  assert.equal(await search.inputValue(),name)
  assert.deepEqual(faults,[])
  console.log('PASS 子任务输入隔离、产物回传与下载、拒绝已改写产物、失败退出码和子沙箱回收')
}finally{
  await browser?.close()
  if(sid)await owner.remove(sid)
  if(vol)await owner.ui('volumes/'+vol.id,undefined,'DELETE')
  await owner.logout()
}
