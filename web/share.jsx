import { useEffect, useState } from "react"
import { api, Btn, CopyText, Editor, ErrorLine, Link, Modal, Select, Table, Text, date, desc, line, useApp, useData } from "./ui"
import { decodeFile } from "./filetools"

export function PreviewResult({ result, large=false }) {
  if(!result)return null
  const body=new TextDecoder().decode(decodeFile(result.data))
  const height=large?"h-[70vh]":"h-80"
  return <>
    <p className={desc}>HTTP {result.status} · {result.contentType || "未指定类型"}</p>
    {result.contentType?.toLowerCase().startsWith("text/html")?
      <iframe title="沙箱网页预览" className={"w-full border border-default rounded-xl bg-white "+height}
        sandbox="" referrerPolicy="no-referrer"
        srcDoc={"<meta http-equiv='Content-Security-Policy' content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\">"+body}/>:
      <pre className={"whitespace-pre-wrap break-all overflow-auto "+height}>{body}</pre>}
  </>
}

export function PortLinks({sid,port}) {
  const {open}=useApp()
  const url=Number.isInteger(+port)&&+port>=1&&+port<=65535?"/sandboxes/"+sid+"/ports/"+(+port)+"/links":""
  const list=useData(url,15)
  const issue=()=>open(close=><Editor title={"分享端口 "+port} close={close} confirm="生成链接"
    initial={{seconds:"300"}} message={false} save={v=>api(url,{expiresIn:+v.seconds})}
    done={r=>open(end=><Modal title="端口分享链接" close={end}>
      <CopyText text={location.origin+"/share#"+r.token} code/>
      <p className={desc}>请立即复制。链接只显示一次，最迟于 {date(r.expiresAt,true)} 失效。</p>
    </Modal>)}>
    {(_,f)=><>
      <Select label="有效时间" options={{60:"1 分钟",300:"5 分钟",900:"15 分钟"}} {...f("seconds")}/>
      <p>任何持有链接的人都可以读取该端口的所有路径。请确认服务的 GET 和 HEAD 请求不会修改数据。</p>
      <p className={desc}>退出登录、暂停实例或关闭端口会使链接失效。</p>
    </>}
  </Editor>)
  const revoke=r=>open(close=><Editor title="撤销端口分享" close={close} confirm="撤销" danger
    save={()=>api(url+"/"+r.id,null,"DELETE")} message="分享已撤销">
    <p>持有该链接的人将无法继续获取内容。</p>
  </Editor>)
  return <section className="space-y-3 border-t border-subtle pt-4">
    <div className={"justify-between "+line}>
      <h3 className="font-medium">限时分享</h3>
      <Btn disabled={!url} onClick={issue}>分享端口</Btn>
    </div>
    <ErrorLine error={list.error}/>
    {!!list.data?.length&&<Table size={4} rows={list.data} columns={[
      ["链接编号",r=><code className="text-xs">{r.id}</code>],
      ["失效时间",r=>date(r.expiresAt,true)],["操作",r=><Link danger onClick={()=>revoke(r)}>撤销</Link>]
    ]}/>}
  </section>
}

export function SharedPreview(){
  // 票据只在当前页面内存中使用，绝不从已有控制台会话取得访问权。
  const [ticket]=useState(()=>location.hash.slice(1))
  const [path,setPath]=useState("/")
  const [version,reload]=useState(0)
  const [view,set]=useState({busy:true})
  useEffect(()=>{
    history.replaceState(null,"","/share")
    document.title="端口预览 · OpenSandbox"
    const abort=new AbortController()
    const query=async()=>{
      if(!/^rp_[a-f0-9]{64}$/.test(ticket))throw new Error("请重新打开完整的分享链接")
      const res=await fetch("/shared-preview?path="+encodeURIComponent(path),{
        headers:{"X-OpenSandbox-Share":ticket},signal:abort.signal,cache:"no-store",credentials:"omit",redirect:"error"
      })
      if(res.status===404||res.status===401||res.status===403)throw new Error("链接已失效，请联系分享者")
      if(!res.ok)throw new Error(res.status===429?"预览请求过多，请稍后刷新":"端口暂不可用，请稍后刷新")
      return res.json()
    }
    set({busy:true})
    query().then(result=>{if(!abort.signal.aborted)set({result})}).catch(error=>{if(!abort.signal.aborted)set({error})})
    return ()=>abort.abort()
  },[ticket,version])
  return <main className="mx-auto max-w-5xl px-4 py-6 sm:p-10 space-y-4 text-sm">
    <div className={line}><img src="/assets/opensandbox.svg" className="size-6" alt="OpenSandbox"/>
      <h1 className="text-xl font-semibold">端口预览</h1></div>
    <form onSubmit={e=>{e.preventDefault();reload(v=>v+1)}} className="flex items-end gap-3">
      <div className="min-w-0 flex-1"><Text label="请求路径" required value={path} onChange={setPath} maxLength={4096}/></div>
      <Btn primary type="submit" loading={view.busy}>刷新</Btn>
    </form>
    <ErrorLine error={view.error}/>
    <PreviewResult result={view.result} large/>
  </main>
}
