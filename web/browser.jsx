import { useEffect, useRef, useState } from "react"
import { Download } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, Btn, Menu, Select, Text, ErrorLine, line, desc, blobSave } from "./ui"

const names={navigate:"打开网页",fill:"填写表单",click:"点击",type:"输入文本",scroll:"滚动",key:"按键",dialog:"处理弹窗",newPage:"新页面",viewport:"调整视口",sample:"补录",layout:"开始录制"}
const sizes=["390x844","1024x720","1280x800","1440x960"]
const dimensions=value=>{const [width,height]=value.split("x").map(Number);return {width,height}}
const when=time=>new Date(time).toLocaleTimeString(document.documentElement.lang,{hour12:false})

// 与控制台接管页面分离。Playwright 通过普通 Shell 工具执行，不能接触私有 CDP 管道。
export const playwrightExample=`const { chromium } = require('/opt/browser/playwright-core')

async function main() {
  const browser = await chromium.launch({
    executablePath: '/opt/browser/chrome-headless-shell',
    args: ['--single-process', '--no-zygote', '--disable-gpu', '--disable-software-rasterizer']
  })
  try {
    const page = await browser.newPage({ viewport: { width: 1024, height: 720 } })
    page.setDefaultTimeout(5000)
    const response = await page.goto('http://127.0.0.1:8000/')
    if (!response.ok()) throw Error('请在文件管理中创建 public/index.html')
    const path = 'downloads/playwright-' + Date.now() + '.png'
    await page.screenshot({ path })
    console.log('截图已保存到 ' + path)
  } finally {
    await browser.close()
  }
}
main()`

// 下载只携带已脱敏的 PNG 和固定动作名称，文档禁用外部资源与脚本。
function saveLayout({frames}){
  const doc=document.implementation.createHTMLDocument("布局回放")
  const policy=doc.createElement("meta")
  policy.httpEquiv="Content-Security-Policy"
  policy.content="default-src 'none'; img-src data:; style-src 'unsafe-inline'"
  doc.head.append(policy)
  doc.body.style="max-width:720px;margin:32px auto;font:16px sans-serif;color:#242424"
  frames.forEach((frame,i)=>{
    const figure=doc.createElement("figure")
    const img=doc.createElement("img")
    img.src="data:image/png;base64,"+frame.data
    img.style="display:block;margin:12px auto;max-width:100%;border:1px solid #ddd;border-radius:8px"
    const caption=doc.createElement("figcaption")
    caption.textContent=(i+1)+" / "+frames.length+"　"+when(frame.time)+"　"+names[frame.action]
    figure.append(caption,img)
    doc.body.append(figure)
  })
  blobSave("browser-layout.html","<!doctype html>"+doc.documentElement.outerHTML,"text/html;charset=utf-8")
}

function Replay({ events, close, download }) {
  const [step,set]=useState(0)
  const [playing,play]=useState(true)
  useEffect(()=>{
    if(!playing||step+1>=events.length)return
    const timer=setTimeout(()=>set(step+1),Math.max(600,Math.min(2000,events[step+1].time-events[step].time)))
    return ()=>clearTimeout(timer)
  },[step,events,playing])
  if(!events.length)return null
  const frame=events[step],end=step+1===events.length
  return <div className="space-y-3">
    {download&&<img alt="布局回放画面" className="block mx-auto max-w-full max-h-[58dvh] rounded-xl border border-subtle" src={"data:image/png;base64,"+frame.data}/>}
    <div className={line}>
    <span className={desc}>{download?"布局":"动作"}回放 {step+1} / {events.length}</span>
    <input type="range" aria-label={download?"布局进度":"动作进度"} min={0} max={events.length-1} value={step}
      className="flex-1 min-w-24 h-1 rounded-full bg-surface-tertiary" onChange={e=>{play(false);set(+e.target.value)}}/>
    <span aria-live="polite">{when(frame.time)}　{names[frame.action]}</span>
    {events.length>1&&<Btn size="sm" quiet onClick={()=>{if(end)set(0);play(end||!playing)}}>{end?"重新播放":playing?"暂停回放":"继续回放"}</Btn>}
    {download&&<Btn size="sm" onClick={download}>下载布局</Btn>}
    <Btn size="sm" quiet onClick={close}>结束回放</Btn>
    </div>
  </div>
}

export function Browser({sid}) {
  const {writable,owner}=useApp()
  const [page,show]=useState()
  const [url,address]=useState("http://127.0.0.1:8000/")
  const [viewport,resize]=useState("1024x720")
  const [text,edit]=useState("")
  const [events,replay]=useState()
  const [frames,view]=useState()
  const [confirm,ask]=useState("")
  const [busy,working]=useState(false)
  const [error,fail]=useState()
  const control=useRef("")
  const mounted=useRef(false)
  const pending=useRef(false)
  const sequence=useRef(0)
  const timer=useRef()
  const path="sandboxes/"+sid+"/browser"
  const send=(action,fields={})=>api(path,action?{action,...fields}:null,action?"POST":"GET",
    control.current?{"X-Browser-Control":control.current}:{})

  async function screen() {
    const current=++sequence.current
    clearTimeout(timer.current)
    try {
      const frame=await send()
      // 操作前发出的旧帧可能晚于接管或归还返回，不能让它覆盖新的控制权和页面。
      if(!mounted.current || pending.current || current!==sequence.current)return
      if(!frame.mine){control.current="";edit("");replay(null);ask("")}
      if(!frame.mine||!frame.layout?.count)view(null)
      if(!frame.eventCount)replay(null)
      show(frame)
      if(frame.running)timer.current=setTimeout(screen,1200)
    } catch (e) {
      // 权限失效或实例暂停后立即清掉上一帧，不保留可继续操作的画面。
      if(mounted.current&&!pending.current&&current===sequence.current){show(null);edit("");replay(null);view(null);ask("");fail(e)}
    }
  }
  useEffect(()=>{
    mounted.current=true
    screen()
    return ()=>{
      mounted.current=false
      clearTimeout(timer.current)
      if(control.current)send("release").catch(()=>{})
    }
  },[sid])

  async function run(action,fields,download=false) {
    if(pending.current)return
    pending.current=true
    clearTimeout(timer.current)
    working(true);fail(null);ask("")
    try {
      const result=await send(action,fields)
      if(action==="takeover"){
        control.current=result.control
        if(!mounted.current)await send("release")
      }
      if(action==="stop"||action==="release")control.current=""
      if(["type","stop","release","clearProfile","newPage"].includes(action))edit("")
      if(["stop","release","clearProfile","newPage"].includes(action))address("http://127.0.0.1:8000/")
      if(action==="frames"&&mounted.current){
        if(download)saveLayout(result)
        else view(result.frames)
      }
      if(action==="events")replay(result.events)
      if(action==="erase"||action==="record")replay(null)
    } catch(e) {fail(e)}
    finally {
      pending.current=false
      if(mounted.current){await screen();working(false)}
    }
  }
  function click(e){
    const box=e.currentTarget.getBoundingClientRect()
    run("click",{x:Math.floor((e.clientX-box.left)*page.width/box.width),
      y:Math.floor((e.clientY-box.top)*page.height/box.height)})
  }
  function download(){
    const bytes=Uint8Array.from(atob(page.data),c=>c.charCodeAt(0))
    const type=page.format==="jpeg"?"jpeg":"png"
    blobSave("chromium."+type,bytes,"image/"+type)
  }
  const mine=writable&&page?.mine
  const size=page?.width+"x"+page?.height
  const layout=page?.layout
  if(mine&&frames?.length)return <div className="space-y-3">
    <ErrorLine error={error}/>
    <Replay events={frames} close={()=>view(null)} download={()=>run("frames",{},true)}/>
  </div>
  return <div className="min-w-0 space-y-3">
    <ErrorLine error={error}/>
    {!page&&error&&<Btn onClick={()=>{fail(null);screen()}}>重试</Btn>}
    {page&&!page.running&&(writable?<div className={line}>
      <Select aria-label="浏览器视口" value={viewport} onChange={resize} options={sizes}/>
      <Btn primary disabled={busy||!page.available} loading={busy} onClick={()=>run("start",dimensions(viewport))}>启动 Chromium</Btn>
      {!page.available&&<span>当前镜像缺少 Chromium</span>}
    </div>:<span>浏览器未启动</span>)}
    {page?.running&&<>
      <div className={line}>
        {mine?<Btn disabled={busy} onClick={()=>run("release")}>归还控制权</Btn>:
          writable&&!page.controlled?<Btn primary disabled={busy} onClick={()=>run("takeover")}>接管 2 分钟</Btn>:
          <span className={desc}>只读画面</span>}
        {mine&&!page.dialog?<Select aria-label="浏览器视口" title={page.version} disabled={busy}
          value={size} onChange={v=>run("viewport",dimensions(v))} options={sizes.includes(size)?sizes:[size,...sizes]}/>:
          <span className={desc} title={page.version}>{page.width} × {page.height}</span>}
        {page.recording&&<span className="text-danger text-sm">动作录制中</span>}
        {page.shared&&writable&&<span className="text-danger text-sm">实时画面共享中，表单内容可见</span>}
        {owner&&page.shared&&<Btn quiet disabled={busy} onClick={()=>run("share",{ttl:0})}>停止共享</Btn>}
        <div className="flex-1"/>
        {page.data&&<Btn icon="下载截图" quiet onClick={download}><Download/></Btn>}
        {mine&&<Btn quiet disabled={busy} onClick={()=>run("stop")}>关闭浏览器</Btn>}
        {owner&&mine&&<Menu label="浏览器资料" heading="资料仅在本次浏览器内保留" items={[
          !page.dialog&&["新开页面并复用资料",()=>run("newPage")],
          ["清除浏览器资料",()=>ask("clearProfile"),"danger"]
        ]}/>}
      </div>
      {confirm==="clearProfile"&&<div className={line}>
        <span>关闭所有网页，清除登录信息、共享和回放，保留下载文件。</span>
        <Btn disabled={busy} onClick={()=>ask("")}>取消</Btn>
        <Btn danger disabled={busy} onClick={()=>run("clearProfile",{pid:page.pid})}>确认清除</Btn>
      </div>}
      {mine&&!page.dialog&&<form className="flex gap-2" onSubmit={e=>{e.preventDefault();run("navigate",{url})}}>
        <div className="flex-1 min-w-0"><Text aria-label="沙箱内网页地址" type="url" required value={url} onChange={address}/></div>
        <Btn primary type="submit" disabled={busy}>打开</Btn>
      </form>}
      {page.dialog&&<div className={line}>
        <span className="wrap-anywhere">{page.dialogMessage||"网页弹窗待处理"}</span>
        {mine&&<><Btn disabled={busy} onClick={()=>run("dialog",{accept:false})}>取消</Btn>
          <Btn primary disabled={busy} onClick={()=>run("dialog",{accept:true})}>确认</Btn></>}
      </div>}
      {page.data&&<button type="button" aria-label="浏览器画面" onClick={click} disabled={busy||!mine}
        style={{width:`min(100%, ${page.width}px, ${(mine?50:68)*page.width/page.height}dvh)`}}
        className="block mx-auto overflow-hidden rounded-xl border border-subtle enabled:cursor-crosshair focus-visible:outline-info">
        <img className="block w-full" draggable={false} alt="沙箱实时截图" src={"data:image/"+(page.format==="jpeg"?"jpeg":"png")+";base64,"+page.data}/>
      </button>}
      {mine&&<>
        {!page.dialog&&<form className={line} onSubmit={e=>{e.preventDefault();run("type",{text})}}>
          <div className="min-w-32 flex-1"><Text aria-label="输入文本" placeholder="输入到当前焦点" autoComplete="off" value={text} onChange={edit}/></div>
          <Btn type="submit" disabled={busy||!text}>输入</Btn>
          {["Tab","Enter","Backspace"].map(key=><Btn key={key} disabled={busy} onClick={()=>run("key",{key})}>{key}</Btn>)}
          {[-1,1].map(dir=><Btn key={dir} disabled={busy} onClick={()=>run("scroll",{x:100,y:100,delta:360*dir})}>{dir>0?"下滚":"上滚"}</Btn>)}
        </form>}
        <div className={line}>
          {owner&&!page.shared&&<Btn quiet disabled={busy} onClick={()=>run("share",{ttl:300})}>向只读成员共享 5 分钟</Btn>}
          <Btn quiet disabled={busy} onClick={()=>run("record",{enabled:!page.recording})}>{page.recording?"停止录制":"录制动作 15 分钟"}</Btn>
          {!!page.eventCount&&<>
            <Btn quiet disabled={busy} onClick={()=>run("events")}>回放动作</Btn>
            <Btn quiet disabled={busy} onClick={()=>run("erase")}>清除记录</Btn>
          </>}
          {owner&&(!layout?<Btn quiet disabled={busy} onClick={()=>ask("layout")}>录制布局</Btn>:
            layout.recording&&<Btn quiet disabled={busy} onClick={()=>run("layout",{enabled:false})}>停止布局录制</Btn>)}
        </div>
        {confirm==="layout"&&<div className={line}>
          <span className={desc}>仅记录最近 32 帧排版与焦点，不记录页面文字和输入。遇到敏感页跳帧，归还后停录，15 分钟后删除。</span>
          <Btn disabled={busy} onClick={()=>ask("")}>取消</Btn>
          <Btn primary disabled={busy} onClick={()=>run("layout",{enabled:true})}>开始录制布局</Btn>
        </div>}
        {layout&&<div className={line}>
          <span className={desc}>布局 {layout.count} 帧 · 已跳过 {layout.skipped} 帧 · {when(layout.expiresAt)} 到期</span>
          {layout.recording&&<Btn quiet disabled={busy} onClick={()=>run("sample")}>补录一帧</Btn>}
          {!!layout.count&&<Btn disabled={busy} onClick={()=>run("frames")}>布局回放</Btn>}
          <Btn quiet disabled={busy} onClick={()=>run("clearFrames")}>清除布局</Btn>
        </div>}
      </>}
      {events&&<Replay events={events} close={()=>replay(null)}/>}
    </>}
  </div>
}
