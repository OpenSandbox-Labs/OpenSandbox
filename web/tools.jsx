import { PortLinks, PreviewResult } from "./share"
import { Processes } from "./terminal"
import { Deliveries, useFileActions, readText, saveFile, decodeFile as decode, encodeFile as encode, downloadLarge, fileRoots } from "./filetools"
import { Desktop } from "./desktop"
import { IDE } from "./ide"
import { Browser, playwrightExample } from "./browser"
import { useEffect, useRef, useState } from "react"
import { ArrowLeft, Download, File, Folder, FolderPlus, Play, Plus, UploadDocuments } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, date, bytes, line, desc, Btn, Link, Menu, Table, Select, Text, Modal, Editor, Refresh, Tabs, CopyText, ErrorLine, blobSave } from "./ui"

const text = s=>new TextDecoder().decode(decode(s))
const initial = {shell:"pwd && ls -la",python:"6 * 7",javascript:"6 * 7",playwright:playwrightExample}
function eventText(e) {
  const text=e.text||e.traceback||e.value||e.name||""
  // 旧版 Python 客体只返回栈帧，补上异常尾行。新版已包含时保持原文。
  if(e.type!=="error"||!e.traceback?.startsWith("Traceback"))return text
  const summary=[e.name,e.value].filter(Boolean).join(": ")
  return text.trimEnd().endsWith(summary)?text:text.trimEnd()+"\n"+summary
}
function Runner({ tool,browser }) {
  const [type,select]=useState("shell")
  const [code,setCode]=useState(initial)
  const [loading,set]=useState(false)
  const [error,fail]=useState()
  const [runs,save]=useState([])
  const output=useRef()
  useEffect(()=>{if(output.current)output.current.scrollTop=output.current.scrollHeight},[runs])
  async function run() {
    if (loading || !code[type].trim())return
    set(true);fail(null)
    try {
      // 将可编辑的 Node 脚本作为 UTF-8 数据传给 Guest，避免和 Shell 语法混合。
      const r=await tool(type==="playwright"?{type:"shell",code:"printf %s "+encode(new TextEncoder().encode(code[type]))+" | base64 -d | node"}:{type,code:code[type]})
      const bad=r.exitCode || r.truncated || r.events?.some(e=>e.type==="error")
      const result=r.events?r.events.filter(e=>e.type!=="number_of_executions").map(eventText).join("\n"):
        [text(r.stdout),text(r.stderr),r.truncated?"输出已截断":"",r.exitCode?"退出码 "+r.exitCode:""].filter(Boolean).join("\n")
      save(old=>[...old.slice(-19),{type,source:code[type],result,bad:!!bad}])
    }catch(e){fail(e)}
    finally {set(false)}
  }
  return <div className="space-y-4" onKeyDown={e=>{if((e.ctrlKey||e.metaKey)&&e.key==="Enter")run()}}>
    <div className="flex gap-3 justify-between items-center">
      <Select aria-label="执行环境" value={type} onChange={select} options={{shell:"Shell",javascript:"JavaScript",python:"Python",...(browser?{playwright:"Playwright · 独立浏览器"}:{})}}/>
      <div className={line}><span className={"hidden sm:block "+desc}>⌘ / Ctrl + Enter</span>
        <Btn primary loading={loading} disabled={loading||!code[type].trim()} onClick={run}><Play/>运行</Btn></div>
    </div>
    <Text multiline={type==="playwright"?16:6} aria-label="命令或代码" spellCheck={false} className="font-mono" value={code[type]} onChange={v=>setCode({...code,[type]:v})}/>
    <div className="flex gap-2 items-center justify-between">
      <h3 className="font-medium">执行结果</h3>{!!runs.length&&<Link onClick={()=>save([])}>清空</Link>}
    </div>
    <div ref={output} className="bg-surface-secondary rounded-xl min-h-28 max-h-64 overflow-auto px-4 divide-y divide-subtle">
      {runs.map((r,i)=><div key={i} className="py-3">
        <div className={"flex justify-between gap-2 items-center "+desc}>
          <code className="truncate">{r.type} &gt; {r.source}</code><CopyText compact text={r.result}/>
        </div>
        <pre className={"text-sm whitespace-pre-wrap wrap-anywhere mt-1 font-mono "+(r.bad?"text-danger":"")}>{r.result||"执行成功，无输出"}</pre>
      </div>)}
    </div>
    <ErrorLine {...{error}}/>
  </div>
}
function Files({ row,tool }) {
  const {open,notify}=useApp()
  const sid=row.sandboxID
  const [dir,setDir]=useState("/home/user")
  const [list,setList]=useState([])
  const [error,fail]=useState()
  const [busy,set]=useState(false)
  const input=useRef()
  const {roots,root:base}=fileRoots(row,dir)
  const into=async(path=dir)=>{
    set(true);fail(null)
    try {const r=await tool({type:"ListDir",path});setList(r.entries);setDir(path)}
    catch(e){fail(e)}
    finally {set(false)}
  }
  useEffect(()=>{into()},[])
  const actions=useFileActions(sid,into)
  const save=(path,data,version)=>saveFile(tool,sid,path,data,version)
  async function openText(r) {
    try{
      const {content,version}=r?await readText(tool,r):{content:"",version:""}
      open(close=><Editor title={r?"编辑文件":"新建文件"} width="lg" close={close} confirm="保存"
        initial={{path:r?.path||dir+"/",content}} save={v=>save(v.path,new TextEncoder().encode(v.content),version)} done={()=>into()}>
        {(_,f)=><><Text label="文件路径" required {...f("path")} disabled={!!r}/>
          <Text label="文件内容" multiline={12} spellCheck={false} className="font-mono" {...f("content")}/></>}
      </Editor>)
    }catch(e){fail(e)}
  }
  async function download(r) {
    try{blobSave(r.name,+r.size>1048576?await downloadLarge(sid,r):decode((await tool({type:"read",path:r.path})).data))}catch(e){fail(e)}
  }
  function change(type,r) {
    const title={MakeDir:"新建目录",Move:"重命名或移动",Remove:"删除文件或目录"}[type]
    open(close=><Editor {...{title,close}} initial={{path:r?.path || dir+"/"}} danger={type==="Remove"} confirm={type==="Remove"?"删除":"确定"}
      save={v=>tool({type,path:r?.path||v.path,newPath:v.path})} done={()=>into()}>
      {(_,f)=>type==="Remove"?<p>确认删除 {r.path}？</p>:<Text label="目标路径" required {...f("path")}/>}
    </Editor>)
  }
  async function upload(e) {
    const file=e.target.files?.[0]
    e.target.value=""
    if(!file)return
    if(file.size>8*1048576){fail(new Error("文件上传上限 8 MiB"));return}
    const dest=dir+"/"+file.name
    async function send(){return save(dest,new Uint8Array(await file.arrayBuffer()),list.some(x=>x.name===file.name)?undefined:"")}
    if(list.some(x=>x.name===file.name)){
      open(close=><Editor title="覆盖文件" close={close} save={send} done={()=>into()} confirm="覆盖" danger>
        <p>已存在同名文件 {file.name}，确认覆盖？</p>
      </Editor>);return
    }
    try{await send();notify("上传成功");await into()}catch(err){fail(err)}
  }
  return <div className="space-y-4">
    <div className={line}>
      <Btn icon="上一级" disabled={busy||dir===base} onClick={()=>into(dir.slice(0,dir.lastIndexOf("/")))}><ArrowLeft/></Btn>
      <Select aria-label="工作目录" value={base} options={roots} onChange={into}/>
      {base!==dir&&<code className="text-sm wrap-anywhere">{dir.slice(base.length)}</code>}
      <Refresh onClick={()=>into()}/>
      <div className="flex-1"/>
      <Btn onClick={()=>open(close=><Deliveries {...{sid,dir,close}}/>)}>文件链接</Btn>
      <Btn onClick={()=>change("MakeDir")}><FolderPlus/>新建目录</Btn>
      <Btn onClick={()=>openText()}><Plus/>新建文件</Btn>
      <input type="file" hidden ref={input} onChange={upload} aria-label="选择文件"/>
      <Btn primary onClick={()=>input.current.click()}><UploadDocuments/>上传</Btn>
    </div>
    <ErrorLine error={error}/>
    <Table rows={list} size={8} rowKey={r=>r.path} empty={busy?"正在加载…":"空目录"} columns={[
      ["名称",r=><div className="flex gap-2 items-center">{r.type===2?<Folder className="size-4"/>:<File className="size-4"/>}
        <Link onClick={()=>r.type===2?into(r.path):openText(r)}><span className="block truncate max-w-60">{r.name}</span></Link></div>,r=>r.name],
      ["大小",r=>r.type===2?"—":bytes(+r.size),r=>+r.size],["修改时间",r=>date(r.modifiedTime,true)],
      ["权限",r=><code className={desc}>{r.permissions}</code>],
      ["操作",r=><div className={line}>{r.type===1&&<Btn size="sm" quiet icon="下载" onClick={()=>download(r)}><Download/></Btn>}
        <Menu label={"文件操作 "+r.name} items={[...actions(r),["重命名或移动",()=>change("Move",r)],["删除",()=>change("Remove",r),"danger"]]}/></div>],
    ]}/>
  </div>
}
function Preview({tool,sid}) {
  const [port,setPort]=useState("8000")
  const [path,setPath]=useState("/")
  const [result,set]=useState()
  const [error,fail]=useState()
  async function preview(e) {
    e.preventDefault();fail(null);set(null)
    try {set(await tool({type:"preview",port:+port,path}))} catch(err){fail(err)}
  }
  return <>
    <form onSubmit={preview} className="flex gap-3 items-end flex-wrap">
      <div className="w-24"><Text label="端口" type="number" min="1" max="65535" value={port} onChange={setPort}/></div>
      <div className="flex-1 min-w-0"><Text label="请求路径" value={path} onChange={setPath}/></div>
      <Btn primary type="submit">预览</Btn>
    </form>
    <ErrorLine error={error}/>
    <PreviewResult result={result}/>
    <PortLinks sid={sid} port={port}/>
  </>
}
export function Tools({ row, close }) {
  const {refresh,open,writable}=useApp()
  const browser=row.browser
  const [tab,select]=useState(browser?"browser":"run")
  const [opened,setOpened]=useState(false)
  const [dirty,setDirty]=useState(false)
  const [desktopPath,setDesktopPath]=useState("/home/user/notes.txt")
  if(!writable)return <Modal title="浏览器" width="xl" close={close}><Browser sid={row.sandboxID}/></Modal>
  const tool=body=>api("sandboxes/"+row.sandboxID+"/tool",body)
  function leave(){
    const finish=()=>{refresh();close()}
    if(!dirty)return finish()
    open(end=><Editor title="放弃未保存的编辑" close={end} danger confirm="放弃并关闭" message={false}
      save={()=>{}} done={finish}><p>关闭工具会丢失 IDE 中尚未保存的修改。</p></Editor>)
  }
  return <Modal title={"沙箱工具 · "+(row.metadata?.name || row.sandboxID)} width="xl" close={leave}>
    <Tabs value={tab} onChange={v=>{select(v);if(v==="ide")setOpened(true)}} options={{...(browser?{browser:"浏览器"}:{}),run:"命令与代码",ide:"IDE",...(row.desktop&&{desktop:"桌面"}),terminal:"交互终端",tasks:"后台任务",files:"文件管理",preview:"端口预览"}}/>
    {tab==="browser"&&<Browser sid={row.sandboxID}/>}
    <div hidden={tab!=="run"}><Runner tool={tool} browser={browser}/></div>
    {opened&&<div hidden={tab!=="ide"}><IDE {...{row,tool,setDirty}} active={tab==="ide"}
      desktop={path=>{setDesktopPath(path);select("desktop")}}/></div>}
    {tab==="desktop"&&<Desktop sid={row.sandboxID} tool={tool} path={desktopPath} setPath={setDesktopPath}/>}
    {tab==="terminal"&&<Processes terminal sid={row.sandboxID} tool={tool}/>}
    {tab==="tasks"&&<Processes sid={row.sandboxID} tool={tool}/>}
    {tab==="files"&&<Files row={row} tool={tool}/>}
    {tab==="preview"&&<Preview tool={tool} sid={row.sandboxID}/>}
  </Modal>
}
