import { useState } from "react"
import { api, useApp, useData, Data, date, bytes, line, desc, Table, Link, Btn, Text, Select, Modal, Editor, ErrorLine, CopyText, blobSave } from "./ui"

const mib=1048576
const base=sid=>"/sandboxes/"+sid

export function fileRoots(row,dir) {
  // 运行中追加的卷位于 /mnt/live/ 下，目录层数与创建时挂载的卷不同。上一级止于实际挂载点。
  const roots=[...new Set(["/home/user",...(row.volumeMounts||[]).map(m=>m.path)])]
  const root=roots.filter(p=>dir===p||dir.startsWith(p+"/")).sort((a,b)=>b.length-a.length)[0]
  return {roots,root:root||dir}
}

export const decodeFile = s=>Uint8Array.from(atob(s||""),v=>v.charCodeAt(0))
export function encodeFile(data) {
  let bytes=""
  for(let i=0;i<data.length;i+=16384)bytes+=String.fromCharCode(...data.subarray(i,i+16384))
  return btoa(bytes)
}
export function saveFile(tool,sid,path,data,version) {
  if(data.length>768*1024)return sendLarge(sid,path,new Blob([data]),version)
  return tool({type:"write",path,data:encodeFile(data),version})
}
export async function readText(tool,r) {
  if(+r.size>mib)throw new Error("文本编辑上限 1 MiB，请下载后编辑")
  const {data,version}=await tool({type:"read",path:r.path})
  let content
  try{content=new TextDecoder("utf-8",{fatal:true,ignoreBOM:true}).decode(decodeFile(data))}
  catch{throw new Error("文件不是 UTF-8 文本，请下载后查看")}
  if(content.includes("\0"))throw new Error("二进制文件请下载后查看")
  return {path:r.path,content,version}
}

export async function sendLarge(sid,path,file,version) {
  if (file.size>8*mib) throw new Error("文件上传上限 8 MiB")
  const hash=await crypto.subtle.digest("SHA-256",await file.arrayBuffer())
  const sha256=Array.from(new Uint8Array(hash),b=>b.toString(16).padStart(2,"0")).join("")
  const start=base(sid)+"/file-uploads"
  const {id}=await api(start,{path,size:file.size,sha256,version})
  const url=start+"/"+id
  try {
    for(let offset=0;offset<file.size;offset+=mib)
      await api(url+"?offset="+offset,file.slice(offset,offset+mib),"PUT")
    return await api(url+"/commit",{})
  } catch(e) {
    // 保留最初的错误，取消失败的分段会按服务端到期时间清理。
    await api(url,null,"DELETE").catch(()=>{})
    throw e
  }
}

export async function downloadLarge(sid,r) {
  if (+r.size>8*mib)throw new Error("控制台下载上限 8 MiB")
  const chunks=[]
  let tag
  for(let offset=0;offset<+r.size;offset+=mib) {
    const res=await api(base(sid)+"/files?path="+encodeURIComponent(r.path),null,"GET",
      {Range:"bytes="+offset+"-"+(offset+mib-1),...(tag&&{"If-Match":tag})})
    tag=res.headers.get("etag")
    if(!tag||!res.headers.get("content-range")?.endsWith("/"+r.size))throw new Error("文件已变化，请刷新目录后重试")
    chunks.push(await res.blob())
  }
  return new Blob(chunks)
}

function share(open,sid,path,method) {
  open(close=><Editor title={method==="GET"?"创建下载链接":"创建上传链接"} close={close} confirm="创建链接"
    initial={{path,minutes:5}} message={false}
    save={v=>api(base(sid)+"/file-links",{path:v.path,method,expiresIn:60*+v.minutes})}
    done={r=>open(end=><Modal title={method==="GET"?"下载链接":"上传链接"} close={end}>
      <div className="rounded-xl bg-surface-secondary p-3"><CopyText code text={new URL(r.relativeUrl,location.origin).href}/></div>
      <p className={desc}>{method} · {bytes(r.maxBytes)} · {date(r.expiresAt)} 到期</p>
    </Modal>)}>
    {(_,f)=><>
      <Text label="文件路径" required disabled={method==="GET"} {...f("path")}/>
      <Text label="有效期（分钟）" type="number" required min="1" max="15" {...f("minutes")}/>
      <p>{method==="GET"?"持有链接的人可下载此路径的当前文件，最大 1 MiB。":"持有链接的人可用 POST 写入或覆盖目标文件，最大 1 MiB。"}</p>
    </>}
  </Editor>)
}

export function useFileActions(sid,reload) {
  const {open}=useApp()
  return r=>[
    r.type===1 && +r.size<=mib && ["创建下载链接",()=>share(open,sid,r.path,"GET")],
    r.type===1 && +r.size<=8*mib && ["导出交付物",()=>open(close=><Editor {...{close}} title="导出交付物" initial={{hours:"1"}} confirm="导出"
      save={v=>api(base(sid)+"/artifacts",{path:r.path,expiresIn:3600*+v.hours})}
      done={()=>open(end=><Deliveries close={end}/>)}>
      {(_,f)=><>
        <p className="break-all">{r.path}</p>
        <Select label="保留时间" options={{1:"1 小时",6:"6 小时",24:"24 小时"}} {...f("hours")}/>
        <p className={desc}>释放沙箱后，仍可在实例页的交付物列表下载此版本。</p>
      </>}
    </Editor>)],
    r.type!==3 && ["修改权限",()=>open(close=><Editor {...{close}} title="修改权限" confirm="保存"
      initial={{mode:r.mode.toString(8)}} done={()=>reload()}
      save={v=>api(base(sid)+"/files/permissions",{path:r.path,mode:parseInt(v.mode,8)})}>
      {(_,f)=><>
        <p className="break-all">{r.path}</p>
        <Text label="权限（八进制）" pattern="[4-7][0-7]{2}" maxLength={3} required {...f("mode")}/>
      </>}
    </Editor>)]
  ]
}

export function Deliveries({close,sid,dir}) {
  const {open}=useApp()
  const path=sid?base(sid)+"/file-links":"/artifacts"
  const source=useData(path)
  const [error,fail]=useState()
  const verb=sid?"撤销":"删除"
  async function download(r) {
    fail(null)
    try {blobSave(r.path.split("/").pop(),await (await api(path+"/"+r.id)).blob())}
    catch(e){fail(e)}
  }
  function remove(r) {
    open(end=><Editor close={end} title={sid?"撤销链接":"删除交付物"} confirm={verb} danger
      save={()=>api(path+"/"+r.id,null,"DELETE")}>
      <p className="break-all">确认{verb} {r.path}？</p>
    </Editor>)
  }
  return <Modal title={sid?"文件链接":"交付物"} close={close} width="xl">
    {sid&&<Btn onClick={()=>share(open,sid,dir+"/","POST")}>创建上传链接</Btn>}
    <ErrorLine error={error}/>
    <Data source={source}>{rows=><Table rows={rows} empty={sid?"暂无有效链接":"暂无交付物"} fixedLast columns={[
      ["文件",r=><div className="max-w-64 break-all">{r.path}{!sid&&<div className={desc}>{r.source}</div>}</div>],
      sid?["用途",r=>r.method==="GET"?"下载":"上传"]:["大小",r=>bytes(r.size)],
      !sid&&["SHA-256",r=><CopyText code text={r.sha256} label={r.sha256.slice(0,12)+"…"}/>],
      ["到期时间",r=>date(r.expiresAt)],
      ["操作",r=><div className={line}>{!sid&&<Link onClick={()=>download(r)}>下载</Link>}
        <Link danger onClick={()=>remove(r)}>{verb}</Link></div>]
    ]}/>}</Data>
  </Modal>
}
