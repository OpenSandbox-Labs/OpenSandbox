import { useEffect, useState } from "react"
import { api, Btn, ErrorLine, Text, Select, Refresh, desc, line } from "./ui"

// 查看者只取当前帧。键盘、鼠标和新窗口分别发起授权请求，不在浏览器保留显示服务凭据。
export function Desktop({sid, tool, path, setPath, readOnly=false}) {
  const route="sandboxes/"+sid+"/desktop"
  const [screen,show]=useState()
  const [text,setText]=useState("")
  const [busy,setBusy]=useState(false)
  const [error,fail]=useState()
  async function control(action,values={},create=false) {
    if(busy)return
    setBusy(true);fail(null)
    try{
      if(create)await tool({type:"write",path,version:"",data:""})
      if(action){
        const result=await api(route,{action,...values})
        if(action==="type")setText("")
        if(action==="open"&&!result.window)fail(new Error("编辑器尚未就绪，请刷新桌面"))
      }
      show(await api(route))
    } catch(e) {
      show(null);fail(e)
    } finally {setBusy(false)}
  }
  useEffect(()=>{control()},[sid])
  function click(e){
    const r=e.currentTarget.getBoundingClientRect()
    const x=Math.floor((e.clientX-r.left)*screen.width/r.width)
    const y=Math.floor((e.clientY-r.top)*screen.height/r.height)
    if(x>=0&&x<screen.width&&y>=0&&y<screen.height)control("click",{x,y})
  }
  const img=screen&&<img alt="Linux 桌面截图" className="w-full rounded-lg" draggable="false"
    src={"data:image/png;base64,"+screen.image}/>
  return <div className="space-y-3">
    <div className={line}>
      {!readOnly&&<>
        <div className="min-w-44 flex-1">
          <Text aria-label="桌面文件路径" value={path} onChange={setPath} disabled={busy}/>
        </div>
        <Btn disabled={busy||!path} onClick={()=>control("open",{path},true)}>新建并打开</Btn>
        <Btn primary disabled={busy||!path} onClick={()=>control("open",{path})}>打开文件</Btn>
      </>}
      {readOnly&&<span className="font-medium">只读桌面</span>}
      <Refresh onClick={()=>control()}/>
    </div>
    <ErrorLine error={error}/>
    {screen&&<>
      {readOnly?img:<button type="button" className="block w-full cursor-crosshair" aria-label="点击桌面" disabled={busy} onClick={click}>{img}</button>}
      <div className={line}>
        <span className={desc+" grow truncate max-w-full"}>{screen.title||"Linux Desktop"}</span>
        {!readOnly&&screen.windows.length>1&&<Select aria-label="切换窗口" value="" onChange={id=>control("focus",{window:+id})}
          options={[["","切换窗口",true],...screen.windows.map((id,i)=>[id,"NEdit "+(i+1)+" · "+id])]} disabled={busy}/>}
      </div>
    </>}
    {!readOnly&&<form className={line} onSubmit={e=>{e.preventDefault();if(text)control("type",{text})}}>
      <div className="min-w-36 flex-1"><Text aria-label="桌面键入" placeholder="键入英文或符号" value={text} onChange={setText} disabled={busy} maxLength={256}/></div>
      <Btn type="submit" disabled={busy||!text}>键入</Btn>
      {[["Return","回车"],["BackSpace","退格"],["ctrl+a","全选"],["ctrl+z","撤销"],["Escape","Esc"],["ctrl+w","关闭窗口"],["ctrl+s","保存"]].map(([key,label])=>
        <Btn key={key} disabled={busy} onClick={()=>control("key",{key})} primary={key==="ctrl+s"}>{label}</Btn>)}
    </form>}
  </div>
}
