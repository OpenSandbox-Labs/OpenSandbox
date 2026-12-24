// 终端通过 Linux PTY 运行官方 E2B Python SDK，右侧只采集真实租户页面。
import { chromium } from 'playwright-core'
import { client, root, assert, sleep } from './runtime.mjs'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const actor = await client()
const browser = await chromium.launch({executablePath:process.env.OPENSANDBOX_CHROME || '/usr/bin/google-chrome'})
const ui = await browser.newPage({viewport:{width:1080,height:810}, locale:'zh-CN',deviceScaleFactor:1.5})
const screen = await browser.newPage({locale:"zh-CN",viewport:{width:1920,height:1080}})
const dry = process.env.REHEARSE === '1'
const wait = ms => sleep(dry ? 350 : ms)
ui.setDefaultTimeout(6500)
const by = (name,parent=ui) => parent.getByRole('button',{name,exact:true}).first()
const dialog = ui.locator('dialog[open]').last()
let id,rec,recording=false,loop,exit,shell
async function click(el) {
  await focus()
  await el.waitFor()
  const b=await el.boundingBox()
  if (b) await screen.evaluate(({x,y,width,height})=>{
    const dot=document.querySelector('#dot')
    dot.style.left=(x+width/2)*100/1080+'%'
    dot.style.top=(y+height/2)*100/810+'%'
    dot.animate([{opacity:0,scale:1.6},{opacity:1,scale:1,offset:.4},{opacity:0,scale:.65}],{duration:780})
  }, b)
  await sleep(260)
  await el.click()
}
const close=()=>click(by('关闭',dialog))
const row=()=>ui.getByRole('row').filter({hasText:id}).first()
async function refresh(state) {
  await click(by('刷新'))
  await row().getByText(state,{exact:true}).first().waitFor()
}
async function detail(){
  await click(row().getByText(id,{exact:true}).first())
  await by('实例详情',dialog).waitFor()
}
async function frame(){
  const img=await ui.screenshot({type:'jpeg',quality:92,timeout:6000})
  await screen.evaluate(async data=>{
    const im=document.querySelector('img')
    im.src='data:image/jpeg;base64,'+data
    await im.decode()
  },img.toString('base64'))
  return screen.screenshot({type:'jpeg',quality:95})
}
async function capture(){
  // 用单调时钟补齐采集间隔，保留每次 SDK 调用和页面响应的实际时序。
  const start=performance.now()
  let n=0
  while(recording){
    const data=await frame()
    const end=Math.floor((performance.now()-start)/100)
    while(n<=end){
      if(!rec.stdin.write(data))await once(rec.stdin,'drain')
      n++
    }
    await sleep(Math.max(1,start+n*100-performance.now()))
  }
}
async function focus(el,zoom=1.4){
  const rect=el ? await el.boundingBox() : null
  const {width:w,height:h}=ui.viewportSize()
  await screen.evaluate(data=>window.focusBox(data),{rect,w,h,zoom})
  if(!dry)await sleep(550)
}
async function stage(n,title,hint){
  await screen.evaluate(data=>window.stage(data),{n,title,hint})
  await wait(850)
}
let transcript='',output=Promise.resolve()
async function prompt(){
  const until=Date.now()+20000
  while(!transcript.endsWith('>>> ')){
    if(Date.now()>until||shell.exitCode!==null)throw Error('Python 终端未就绪')
    await sleep(40)
  }
  await output
}
async function enter(code,expected){
  await screen.evaluate(()=>window.clearHighlight())
  transcript=''
  // 输入和回显都经过 PTY，画面不重建命令结果。等待下一个提示符再翻到下一步。
  for(let i=0;i<code.length;i+=3){
    shell.stdin.write(code.slice(i,i+3))
    if(!dry)await sleep(76)
  }
  await wait(270)
  shell.stdin.write('\r')
  await prompt()
  assert(!transcript.includes('Traceback'),code)
  const plain=transcript.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g,'').replaceAll('\r','')
  if(expected)assert.match(plain,expected)
  console.log(code,'OK')
  if(expected)await screen.evaluate(()=>window.highlight())
  await wait(850)
  return plain
}
async function hold(label,ms){
  await wait(ms)
  if(dry){await frame();await screen.screenshot({path:'.cache/py-'+label+'.jpg',quality:90})}
}
async function openFile(){
  await click(by('工具',row()))
  await click(by('文件管理',dialog))
  const file=dialog.getByText('sales.txt',{exact:true})
  await file.waitFor()
  await wait(900)
  await click(file)
  const area=dialog.locator('textarea')
  await area.waitFor()
  assert.equal(await area.inputValue(),'120\n80\n50')
  await focus(area,1.32)
}
try{
  const {ticket}=await actor.api('/ops/tickets',{})
  await ui.goto(root+'/sandbox/instances#login='+ticket)
  await ui.getByText('暂无沙箱实例',{exact:true}).waitFor()
  await screen.setContent(readFileSync(new URL('session-screen.html',import.meta.url),'utf8'))
  const xterm='web/node_modules/@xterm/xterm/'
  await screen.addStyleTag({path:xterm+'css/xterm.css'})
  await screen.addScriptTag({path:xterm+'lib/xterm.js'})
  await screen.evaluate(()=>window.init())
  const home=process.cwd()
  shell=spawn('/usr/bin/script',['-qefc','stty cols 50 rows 26; exec "$PY" -qi','/dev/null'],{
    env:{LANG:'C.UTF-8',TERM:'xterm-256color',HOME:home+'/.cache/film-env',PY:home+'/.cache/film-env/bin/python',
      E2B_API_URL:root,E2B_SANDBOX_URL:root,E2B_API_KEY:actor.opts.apiKey,PYTHON_HISTORY:'/dev/null'}})
  shell.stdout.setEncoding('utf8')
  shell.stdout.on('data',data=>{
    transcript+=data
    output=output.then(()=>screen.evaluate(text=>window.out(text),data))
  })
  await prompt()
  await ui.evaluate(()=>document.fonts.ready)
  if(!dry){
    rec=spawn('ffmpeg',['-loglevel','error','-y','-f','image2pipe','-framerate','10','-c:v','mjpeg','-i','-','-vf','fps=30,format=yuv420p','-c:v','libx264','-threads','5','-preset','veryfast','-crf','15','-movflags','+faststart','.cache/OpenSandbox-session.mp4'],{stdio:['pipe','ignore','inherit']})
    exit=once(rec,'exit')
    recording=true
    loop=capture()
  }
  await hold('start',4000)
  await stage(1,'创建沙箱','左侧发起创建。对照两边的沙箱 ID，确认操作的是同一个实例。')
  await enter('from e2b_code_interpreter import Sandbox')
  await enter('box = Sandbox.create("code-interpreter-v1")')
  await enter('sid = box.sandbox_id')
  const answer=await enter('print(sid)',/rl-[a-f0-9]+/)
  id=answer.match(/rl-[a-f0-9]+/)[0]
  await screen.evaluate(v=>document.querySelector('#sid').textContent=v,id)
  await refresh('运行中')
  await focus(row().getByText(id,{exact:true}).first(),1.6)
  await hold('created',3200)
  await stage(2,'写入订单','三笔订单分别是 120、80 和 50 元。在右侧打开 sales.txt，核对金额。')
  await enter('data = "120\\n80\\n50"')
  await enter('f = box.files.write("sales.txt", data)')
  await enter('print(f.path)',/\/home\/user\/sales.txt/)
  await openFile()
  await hold('file',3100)
  await stage(3,'计算总额','在沙箱里运行 Python，把合计金额保存在内存变量 total 中。')
  await enter('code = "total=sum(map(int,open(\'sales.txt\')))"')
  await enter('box.run_code(code + "\\ntotal").text',/'250'/)
  await hold('sum',3500)
  await close();await close()
  await stage(4,'暂停沙箱','暂停后，右侧显示运行资源已释放。下一轮还能用 total 吗？')
  await enter('box.pause(mode="full")',/True/)
  await refresh('已暂停')
  await focus(row().getByText('已暂停',{exact:true}).first(),1.55)
  await wait(1800)
  await detail()
  await focus(dialog.getByText('已释放',{exact:true}).first(),1.42)
  await hold('pause',3600)
  await close()
  await stage(5,'恢复并追加订单','用原 ID 重连。直接在 total 上加 30 元，不再读取订单文件。')
  await enter('box = Sandbox.connect(sid)')
  await enter('box.sandbox_id == sid',/True/)
  await refresh('运行中')
  await detail()
  await click(by('生命周期',dialog))
  const event=dialog.getByText('恢复运行',{exact:true}).first()
  await event.waitFor()
  await focus(event,1.35)
  await enter('box.run_code("total + 30").text',/'280'/)
  await stage(5,'恢复成功','250 + 30 = 280 元。沙箱保留了暂停前的变量，任务可以接着做。')
  await hold('resume',3800)
  await close()
  await stage(5,'核对文件','让沙箱执行 cat 命令，确认三笔原始订单也都还在。')
  await enter('cmd = box.commands.run("cat sales.txt")')
  await enter('print(cmd.stdout)',/120\n80\n50/)
  await openFile()
  await hold('read',3300)
  await close();await close()
  await stage(6,'销毁沙箱','工作结束。左侧释放实例，右侧刷新列表后实例消失。')
  await enter('box.kill()',/True/)
  const done=id;id=null
  await click(by('刷新'))
  const empty=ui.getByText('暂无沙箱实例',{exact:true})
  await empty.waitFor()
  await focus(empty,1.3)
  await hold('kill',2600)
  await focus()
  await ui.setViewportSize({width:1512,height:1134})
  await ui.goto(root+'/sandbox/events?q='+encodeURIComponent(done))
  await ui.getByText(done,{exact:true}).first().waitFor()
  await stage(6,'回看操作记录','实例已销毁，仍可按原 ID 在事件中心查到暂停、恢复和释放记录。')
  await focus(ui.getByText('已释放',{exact:true}).first(),1.65)
  await hold('events',3800)
}finally{
  recording=false
  shell?.stdout.removeAllListeners('data')
  shell?.stdin.end('exit()\r')
  await output
  try{
    if(loop)await loop
    if(rec){rec.stdin.end();assert.equal((await exit)[0],0)}
  }finally{
    if(id)await actor.remove(id)
    await browser.close()
    await actor.logout()
  }
}
