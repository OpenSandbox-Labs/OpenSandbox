import { useEffect, useState } from "react"
import { ArrowLeft, File, Folder, FolderPlus, Play, Plus, Terminal } from "@openai/apps-sdk-ui/components/Icon"
import { Btn, Editor, ErrorLine, Link, Select, Text, desc, line, useApp } from "./ui"
import { decodeFile, readText, saveFile, fileRoots } from "./filetools"
import { Processes } from "./terminal"

const parent=path=>path.slice(0,path.lastIndexOf("/"))
const output=bytes=>new TextDecoder().decode(decodeFile(bytes))

export function IDE({row,tool,setDirty,active,desktop}) {
  const {open}=useApp()
  const [dir,setDir]=useState("/home/user")
  const [list,setList]=useState([])
  const [doc,select]=useState()
  const [text,edit]=useState("")
  const [busy,wait]=useState(false)
  const [error,fail]=useState()
  const [result,show]=useState()
  const [terminal,connect]=useState(false)
  const dirty=!!doc&&doc.content!==text
  const runnable=/\.(?:[cm]?js|sh|py)$/.test(doc?.path||"")
  const {roots,root}=fileRoots(row,dir)
  useEffect(()=>{setDirty(dirty)},[dirty])
  useEffect(()=>{run(()=>listDir(dir))},[])

  async function run(task) {
    if(busy)return
    wait(true);fail(null)
    try{await task()}catch(e){fail(e)}finally{wait(false)}
  }
  async function listDir(path) {
    const {entries}=await tool({type:"ListDir",path})
    setList(entries);setDir(path)
  }
  function replace(next) {
    if(!dirty)return next()
    open(close=><Editor title="放弃未保存的编辑" close={close} danger confirm="放弃修改"
      message={false} save={()=>{}} done={next}><p className="wrap-anywhere">{doc.path}</p></Editor>)
  }
  function choose(file) {
    if(file.type===2)return run(()=>listDir(file.path))
    replace(()=>run(async()=>{
      const next=await readText(tool,file)
      select(next);edit(next.content);show(null)
    }))
  }
  async function write(path,content,version){
    const bytes=new TextEncoder().encode(content)
    if(bytes.length>1048576)throw new Error("文本编辑上限 1 MiB")
    const r=await saveFile(tool,row.sandboxID,path,bytes,version)
    return {path:r.path||path,content,version:r.version}
  }
  function create(kind) {
    function launch(){
      const folder=kind==="dir",copy=kind==="copy"
      open(close=><Editor title={folder?"新建目录":copy?"另存为":"新建文件"} close={close}
        initial={{path:dir+"/"}} confirm="保存" save={({path})=>folder?tool({type:"MakeDir",path}):write(path,copy?text:"","")}
        done={(r,v)=>run(async()=>{
          if(!folder){select(r);edit(r.content);show(null)}
          await listDir(parent(r.path||v.path))
        })}>
        {(_,f)=><Text required label={folder?"目录路径":"文件路径"} {...f("path")}/>}
      </Editor>)
    }
    if(kind==="file")replace(launch)
    else launch()
  }
  function submit(execute=false) {
    if(!doc||busy||(execute&&!runnable))return
    // 只有显式保存或“保存并运行”才写回。冲突后保留本地文本，另存新路径时拒绝覆盖。
    run(async()=>{
      const source=dirty?await write(doc.path,text,doc.version):doc
      select(source);show(null)
      if(execute){
        const r=await tool({type:"runFile",path:source.path,version:source.version})
        show({code:r.exitCode,text:[output(r.stdout),output(r.stderr),r.truncated?"输出已截断":""].filter(Boolean).join("\n")})
      }
    })
  }
  function shortcuts(e){
    if(!e.ctrlKey&&!e.metaKey)return
    if(e.key.toLowerCase()==="s"){e.preventDefault();if(dirty)submit()}
    if(e.key==="Enter"&&runnable){e.preventDefault();submit(true)}
  }
  return <div className="space-y-3">
    <div className="grid gap-4 sm:grid-cols-[13rem_minmax(0,1fr)]">
      <aside className="min-w-0 space-y-2">
        <div className={line}>
          <Btn icon="上一级" size="sm" quiet disabled={busy||dir===root} onClick={()=>run(()=>listDir(parent(dir)))}><ArrowLeft/></Btn>
          <div className="min-w-0 grow">
            <Select aria-label="项目目录" options={roots} value={root} disabled={busy} onChange={path=>run(()=>listDir(path))}/>
          </div>
        </div>
        <div className={line}>
          <Link className="truncate flex-1 text-left cursor-pointer" title={dir} onClick={()=>run(()=>listDir(dir))} disabled={busy}>
            {dir===root?"刷新目录":dir.slice(root.length+1)}
          </Link>
          <Btn quiet size="sm" icon="新建目录" disabled={busy} onClick={()=>create("dir")}><FolderPlus/></Btn>
          <Btn quiet size="sm" icon="新建文件" disabled={busy} onClick={()=>create("file")}><Plus/></Btn>
        </div>
        <div className="max-h-32 sm:max-h-80 overflow-auto">
          {!list.length&&<div className={desc+" p-2"}>{busy?"正在加载…":"空目录"}</div>}
          {list.map(f=><button key={f.path} type="button" disabled={busy} onClick={()=>choose(f)} aria-pressed={doc?.path===f.path}
            className={"cursor-pointer w-full flex items-center gap-2 py-1.5 px-2 text-left rounded-md hover:bg-surface-secondary "+(doc?.path===f.path?"bg-surface-secondary font-medium":"")}>
            {f.type===2?<Folder className="shrink-0 size-4"/>:<File className="shrink-0 size-4"/>}
            <span className="truncate" title={f.name}>{f.name}</span>
          </button>)}
        </div>
      </aside>
      <main className="space-y-3 min-w-0">
        <div className={line}>
          {doc&&<code className="flex-1 min-w-28 truncate" title={doc.path}>{dirty&&"● "}{doc.path.split("/").at(-1)}</code>}
          {doc&&row.desktop&&doc.path.startsWith("/home/user/")&&<Btn size="sm" disabled={busy||dirty} onClick={()=>desktop(doc.path)}>转到桌面</Btn>}
          {doc&&<Btn size="sm" disabled={!dirty||busy} onClick={()=>submit()}>保存</Btn>}
          {runnable&&<Btn primary size="sm" disabled={busy} onClick={()=>submit(true)}><Play/>{dirty?"保存并运行":"运行"}</Btn>}
          <Btn size="sm" aria-pressed={terminal} onClick={()=>connect(!terminal)}><Terminal/>{terminal?"收起终端":"终端"}</Btn>
        </div>
        {doc?<Text multiline={12} aria-label="代码编辑区" spellCheck={false} className="font-mono" autoCapitalize="off"
          value={text} onChange={edit} onKeyDown={shortcuts} readOnly={busy}/>:
          <div className="flex items-center justify-center rounded-lg bg-surface-secondary min-h-36">
            <Btn onClick={()=>create("file")} disabled={busy}><Plus/>创建文件</Btn>
          </div>}
        <ErrorLine error={error}/>
        {error?.status===409&&doc&&<div className={line}>
          <Btn disabled={busy} onClick={()=>create("copy")}>另存为</Btn>
          <Btn disabled={busy} onClick={()=>choose({path:doc.path})}>重新加载</Btn>
        </div>}
        {result&&<div className="rounded-xl bg-surface-secondary p-3 space-y-1.5">
          <span className={result.code?"text-danger":desc}>退出码 {result.code}</span>
          <pre aria-label="文件运行结果" className="whitespace-pre-wrap wrap-anywhere max-h-40 overflow-auto">{result.text}</pre>
        </div>}
      </main>
    </div>
    {active&&terminal&&<Processes terminal sid={row.sandboxID}
      tool={body=>tool(body.type==="terminal"?{...body,cwd:doc?parent(doc.path):dir}:body)}/>}
  </div>
}
