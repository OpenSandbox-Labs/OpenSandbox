// 仅在单次验收的本地回环服务上操作，业务页面和 Chromium 都留在 gVisor 内。
import { client,request,assert,until } from './runtime.mjs'
import { randomBytes } from 'node:crypto'
import { readFileSync } from 'node:fs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client(), peer=await client()
const {sandboxID}=await owner.api('/sandboxes',{templateID:'browser',memoryMB:512,timeout:240})
const path='/sandboxes/'+sandboxID+'/browser'
const url='http://127.0.0.1:8000/'
const api=(action,params)=>owner.api(path,{action,...params})
const install=html=>owner.ui('sandboxes/'+sandboxID+'/tool',{
  type:'write',path:'public/index.html',data:Buffer.from(html).toString('base64')
})
const run=(user,token,action,params)=>request('/console'+path,
  {...user.login,...(token&&{'x-browser-control':token})},{action,...params})
let control=''
const tab=(action,params)=>run(owner,control,action,params)
const page=`<!doctype html><meta charset="utf-8"><style>
  main{padding:32px} input,button{font-size:18px;margin:16px;height:36px}
</style><main><h1>未公开的报告</h1><input id="report"><button>导出</button></main>
<script>
  if(document.cookie.includes("scope=local") && localStorage.done && !sessionStorage.done) document.body.id='reused'
  if(!document.cookie&&!localStorage.done&&!sessionStorage.done) document.body.id='clean'
  document.cookie="scope=local"
  localStorage.done=sessionStorage.done='yes'
</script>`
try {
  const boot=await api('start',{width:1024,height:720})
  await assert.rejects(api('viewport',{width:8000,height:640}),{status:400})
  await assert.rejects(api('frames'),{status:403})
  await assert.rejects(api('layout',{enabled:true}),{status:403})
  await assert.rejects(tab('layout',{enabled:true}),{status:403})
  await assert.rejects(tab('clearProfile',{pid:boot.pid}),{status:403})
  await install('<input type=password value="sensitive">')
  await api('navigate',{url})
  control=(await tab('takeover')).control
  await assert.rejects(tab('frames'),{status:404})
  await assert.rejects(tab('layout',{enabled:true,ttl:901}),{status:400})
  const first=await tab('layout',{enabled:true})
  assert.equal(first.count,0)
  assert.equal(first.skipped,1)
  assert.ok(first.expiresAt>Date.now() && first.expiresAt<=Date.now()+900000)
  await assert.rejects(run(peer,control,'frames'),{status:403})

  await install(page)
  await tab('navigate',{url})
  await tab('click',{selector:'#clean'})
  await tab('viewport',{width:1280,height:800})
  const live=await owner.api(path)
  assert.equal(live.pid,boot.pid)
  const screenshot=Buffer.from(live.data,'base64')
  assert.equal(screenshot.readUInt32BE(16),1280)
  assert.equal(screenshot.readUInt32BE(20),800)
  const secret=randomBytes(10).toString('hex')
  await tab('fill',{selector:'#report',text:secret})
  const a=(await tab('frames')).frames.at(-1)
  await tab('fill',{selector:'#report',text:'另一个值'})
  const latest=await tab('frames')
  const b=latest.frames.at(-1)
  assert.equal(a.action,'fill')
  assert.equal(a.data,b.data,'文本内容变化不应改变布局色块')
  assert.notEqual(a.data,live.data)
  assert.notEqual(a.data,latest.frames[0].data)
  assert.equal(latest.expiresAt,first.expiresAt)
  const captured=JSON.stringify(latest)
  for(const raw of [secret,control,url,'未公开的报告','另一个值','#report']) assert.ok(!captured.includes(raw))
  for(const frame of latest.frames){
    assert.deepEqual(Object.keys(frame).sort(),['action','data','height','time','width'])
    const body=Buffer.from(frame.data,'base64')
    assert.equal(body.subarray(1,4).toString(),'PNG')
    assert.equal(body.readUInt32BE(16),frame.width)
    assert.equal(body.readUInt32BE(20),frame.height)
    assert.ok(body.length>400 && frame.width<=640 && frame.height<=480)
  }
  console.log('PASS 512 MiB 实机切换视口，布局 PNG 尺寸校验，修改输入内容后脱敏帧完全相同')

  await tab('navigate',{url:url+'?ticket=private'})
  await install('<h1>提交</h1><iframe src="about:blank"></iframe>')
  await tab('navigate',{url})
  await install('<main data-private>敏感记录</main>')
  await tab('navigate',{url})
  await install('<canvas></canvas>')
  await tab('navigate',{url})
  const last=await tab('frames')
  assert.equal(last.skipped,first.skipped+4)
  assert.equal(last.count,latest.count)
  await tab('release')
  await assert.rejects(tab('frames'),{status:403})
  const another=(await run(peer,null,'takeover')).control
  await assert.rejects(run(peer,another,'frames'),{status:404})
  await run(peer,another,'release')
  control=(await run(owner,null,'takeover')).control
  assert.equal((await tab('frames')).recording,false)
  await assert.rejects(tab('sample'),{status:409})
  await tab('clearFrames')
  await assert.rejects(tab('frames'),{status:404})
  console.log('PASS 密码、查询参数、子文档、私密标记和画布跳帧，归还停止，跨登录访问被拒，主动清除')

  await install(page)
  await tab('newPage')
  await tab('navigate',{url})
  await tab('click',{selector:'#reused'})
  await tab('layout',{enabled:true,ttl:2})
  assert.equal((await tab('frames')).count,1)
  await tab('sample')
  assert.equal((await tab('layout',{enabled:false})).count,2)
  await until(async()=>{
    try{await tab('frames');return false}catch(e){assert.equal(e.status,404);return true}
  },'回放到期')
  await tab('layout',{enabled:true})
  await tab('share',{ttl:45})
  await assert.rejects(tab('clearProfile',{pid:boot.pid+1}),{status:409})
  const cleared=await tab('clearProfile',{pid:boot.pid})
  assert.notEqual(cleared.pid,boot.pid)
  assert.equal(cleared.width,1280)
  await assert.rejects(tab('frames'),{status:404})
  assert.equal((await owner.api(path)).shared,false)
  await tab('navigate',{url})
  await tab('click',{selector:'#clean'})
  await tab('stop')
  console.log('PASS 布局主动采样和独立到期，换页复用 Cookie 与本地存储，清空资料时拒绝旧版本并回收共享')

  // 客户脚本仅作为普通 shell 请求体发送，验收机不执行里面的 Chromium 代码。
  const source=readFileSync(new URL('./browser-playwright.cjs',import.meta.url),'utf8')
  const tool=body=>owner.ui('sandboxes/'+sandboxID+'/tool',body)
  const cmd=await tool({type:'shell',code:"node <<'GUEST'\n"+source+"\nGUEST"})
  assert.equal(cmd.exitCode,0)
  assert.equal(Buffer.from(cmd.stdout,'base64').toString().trim(),'playwright-ok')
  const read=async path=>Buffer.from((await tool({type:'read',path})).data,'base64')
  assert.equal((await read('downloads/playwright.txt')).toString(),'工作盘报告')
  const picture=await read('playwright.png')
  assert.equal(picture.readUInt32BE(16),720)
  assert.equal(picture.readUInt32BE(20),480)
  assert.equal((await owner.api(path)).running,false)
  console.log('PASS Guest 普通身份运行独立的 Playwright，原生表单、下载和 720×480 截图可由文件接口读取')
} finally {
  await owner.remove(sandboxID)
  await Promise.all([owner.logout(),peer.logout()])
}
