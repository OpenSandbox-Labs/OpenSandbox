// 浏览器和网页服务都运行在待测沙箱内，本脚本只向自有测试命名空间调用 HTTP API。
import { client, request, assert, until } from './runtime.mjs'
import { createHash, randomBytes } from 'node:crypto'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)

const owner=await client(), peer=await client(), other=await client('other')
const ids=[]
async function launch(user){
  const {sandboxID,browser}=await user.api('/sandboxes',{templateID:'browser',timeout:180})
  ids.push([user,sandboxID])
  assert.equal(browser,true)
  return sandboxID
}
const page='http://127.0.0.1:8000/'
const fixture=`<!DOCTYPE html><meta charset="utf-8"><title>离线表单</title>
  <body style="background:#edf5fe"><h1>任务结果</h1>
  <input id="name" style="position:fixed;left:32px;top:152px;width:360px;height:40px">
  <input id="pass" type="password">
  <button id="export">下载</button><script>
  document.getElementById("export").onclick=()=>{
    if (!confirm("确认下载？")) return
    const link=document.createElement('a')
    link.download="result.txt"
    link.href=URL.createObjectURL(new Blob([document.getElementById("name").value]))
    link.click()
    document.cookie="job=done"
    localStorage.setItem("job","done")
    document.body.style.background='#defce8'
  }
  </script>`
const write=html=>({type:'write',path:'public/index.html',data:Buffer.from(html).toString('base64')})
try {
  await assert.rejects(owner.api('/sandboxes',{templateID:'browser',memoryMB:256}),{status:400})
  const sid=await launch(owner)
  const path='/sandboxes/'+sid
  const url=path+'/browser'
  const tool=body=>owner.ui('sandboxes/'+sid+'/tool',body)
  const shell=async code=>{
    const r=await tool({type:'shell',code})
    assert.equal(r.exitCode,0)
    return Buffer.from(r.stdout,'base64').toString()
  }
  const act=(action,params)=>owner.api(url,{action,...params})
  const manual=(user,token,action,params)=>request('/console'+url,
    {...user.login,...(token&&{'x-browser-control':token})},{action,...params})
  await tool(write(fixture))
  assert.equal((await owner.api(url)).running,false)
  await assert.rejects(manual(owner,null,'takeover'),{status:409})
  await assert.rejects(other.api(url),{status:404})
  await assert.rejects(other.api(url,{action:'start'}),{status:404})
  await assert.rejects(act('start',{width:8192}),{status:400})
  const boot=await act('start',{width:960,height:640})
  assert.equal(boot.running,true)
  assert.match(boot.version,/Chrome\/160\.0\.8195\.19$/)
  assert.equal(boot.recording,false)
  assert.equal(boot.eventCount,0)
  const proc=await shell('stat -c %u /proc/'+boot.pid+'; cat /proc/'+boot.pid+'/comm')
  assert.match(proc,/^1001\nchrome-headless/)
  await assert.rejects(act('Runtime.evaluate',{expression:'1'}),{status:400})
  for(const url of ['https://outside.invalid/','file:///etc/passwd','http://user@127.0.0.1:8000/']){
    await assert.rejects(act('navigate',{url}),{status:403})
  }
  await act('record',{enabled:true})
  await act('navigate',{url:page})
  const before=await owner.api(path)
  const frame=await owner.api(url)
  const after=await owner.api(path)
  assert.equal(after.last,before.last)
  assert.equal(after.calls,before.calls)
  const png=Buffer.from(frame.data,'base64')
  assert.equal(png.subarray(1,4).toString(),'PNG')
  assert.equal(png.readUInt32BE(16),960)
  assert.equal(png.readUInt32BE(20),640)
  assert.ok(png.length>2000)
  console.log('PASS gVisor 内 Chromium、回环地址限制、只读画面不续租，960×640 PNG '+png.length+' 字节')

  const name='表单-'+randomBytes(8).toString('hex')
  const pass=randomBytes(12).toString('hex')
  await act('fill',{selector:'#pass',text:pass})
  await assert.rejects(act('fill',{selector:'#missing',text:'test'}),{status:404})
  await assert.rejects(manual(owner,null,'type',{text:'denied'}),{status:403})
  await assert.rejects(request(url,owner.login,{action:'type',text:'denied'}),{status:403})
  await assert.rejects(act('takeover'),{status:403})
  const {control}=await manual(owner,null,'takeover')
  assert.equal((await owner.api(url)).controlled,true)
  await assert.rejects(manual(peer,null,'takeover'),{status:409})
  await assert.rejects(manual(peer,control,'type',{text:'denied'}),{status:403})
  await assert.rejects(act('click',{selector:'#export'}),{status:409})
  await assert.rejects(act('stop'),{status:409})
  await manual(owner,control,'click',{x:64,y:167})
  await manual(owner,control,'type',{text:name+'x'})
  await manual(owner,control,'key',{key:'Backspace'})
  const filled=await owner.api(url)
  assert.ok(filled.data!==frame.data,'填写表单后画面未变化')
  await manual(owner,control,'release')
  await assert.rejects(manual(owner,control,'type',{text:'denied'}),{status:403})
  const temporary=await manual(peer,null,'takeover',{ttl:1})
  await until(async()=>!(await owner.api(url)).controlled,'接管到期')
  await assert.rejects(manual(peer,temporary.control,'type',{text:'denied'}),{status:403})
  console.log('PASS 人工接管、自动输入互斥、跨登录会话拒绝、主动归还和到期撤权')

  await act('click',{selector:'#export'})
  const prompt=await owner.api(url)
  assert.equal(prompt.dialog,'confirm')
  assert.equal(prompt.dialogMessage,'确认下载？')
  assert.ok(!JSON.stringify(await owner.api(url+'?view=events')).includes(prompt.dialogMessage))
  await act('dialog',{accept:true})
  await until(async()=> (await tool({type:'ListDir',path:'downloads'})).entries.some(e=>e.name==='result.txt'),'浏览器下载')
  const data=Buffer.from((await tool({type:'read',path:'downloads/result.txt'})).data,'base64')
  assert.equal(data.toString(),name)
  const checksum=createHash('sha256').update(name).digest('hex')
  const script="node -e 'const f=require(\"node:fs\").readFileSync(\"downloads/result.txt\");console.log(require(\"node:crypto\").createHash(\"sha256\").update(f).digest(\"hex\"))'"
  assert.equal((await shell(script)).trim(),checksum)
  await act('record',{enabled:false})
  const timeline=await owner.api(url+'?view=events')
  assert.ok(timeline.events.some(e=>e.action==='click'))
  assert.ok(timeline.events.some(e=>e.action==='fill'))
  assert.ok(timeline.expiresAt>Date.now()&&timeline.expiresAt<=Date.now()+900000)
  for(const entry of timeline.events) assert.deepEqual(Object.keys(entry).sort(),['action','time'])
  for(const unknown of [name,pass,page,'#pass',control]) assert.ok(!JSON.stringify(timeline).includes(unknown))
  await act('erase')
  assert.equal((await act('events')).events.length,0)
  await assert.rejects(owner.api(path+'/snapshots',{}),{status:409})
  await assert.rejects(owner.api(path+'/fork',{count:1}),{status:409})
  await owner.api(path+'/pause',{})
  await assert.rejects(owner.api(url),{status:409})
  await assert.rejects(owner.api(path+'/snapshots',{}),{status:409})
  assert.equal((await owner.api(path)).state,'paused')
  await owner.api(path+'/connect',{timeout:120})
  assert.equal((await owner.api(url)).pid,boot.pid)
  console.log('PASS 坐标及键盘、确认弹窗、浏览器下载、同工作盘 Node.js 计算摘要、脱敏回放、拒绝复制资料')

  const second=await launch(other)
  const otherTool=body=>other.ui('sandboxes/'+second+'/tool',body)
  const remote=(action,fields)=>other.api('/sandboxes/'+second+'/browser',{action,...fields})
  const blank=write('<body><script>if(!document.cookie&&!localStorage.job)document.body.id="isolated"</script>')
  await otherTool(blank)
  await remote('start')
  await remote('navigate',{url:page})
  await remote('screen')
  await remote('click',{selector:'#isolated'})
  await assert.rejects(otherTool({type:'read',path:'downloads/result.txt'}),{status:404})
  await act('stop')
  assert.equal((await owner.api(url)).running,false)
  await shell('test ! -e /proc/'+boot.pid+' && ! ls /tmp/chromium-* 2>/dev/null')
  await tool(blank)
  await act('start')
  await act('navigate',{url:page})
  await act('click',{selector:'#isolated'})
  await act('stop')
  await remote('stop')
  console.log('PASS 第二租户资料与文件隔离、关闭清除临时资料')
} finally {
  await Promise.all(ids.map(([user,id])=>user.remove(id)))
  await Promise.all([owner.logout(),peer.logout(),other.logout()])
}

await import('./browser-session.mjs')
