import { useEffect, useState } from "react"
import { Plus } from "@openai/apps-sdk-ui/components/Icon"
import { useApp, useData, api, Data, Header, Btn, Refresh, Link, Table, Modal, Editor, Select, Text, Facts, CopyText, ErrorLine, Empty, line, desc, section, bytes, date, now } from "./ui"

const access={read:"导入",write:"导出",readwrite:"导入和导出"}
const locationOf=g=>"s3://"+g.bucket+"/"+g.prefix
const endpoint=(g,op)=>"/sandboxes/"+g.sid+"/s3/"+g.id+"/"+op
const mib=1048576

function Authorize({root,close}){
  const sandboxes=useData("sandboxes")
  const keys=useData("keys")
  const available=(sandboxes.data||[]).filter(s=>["running","paused"].includes(s.state)&&!s.trial)
  const identities=(keys.data||[]).filter(k=>k.enabled&&!k.mcpTools&&(!k.policy||["egress","files"].every(a=>k.policy.actions.includes(a)))&&(!k.expiresAt||k.expiresAt>now()))
  const modes=Object.entries(access).filter(([k])=>root.access==="readwrite"||k===root.access)
  return <Editor title="新建对象授权" close={close} confirm="授权" message="已授权"
    initial={{sid:"",key:"",prefix:root.prefix,access:modes[0][0],minutes:60,budget:8}}
    save={v=>api("s3",{sid:v.sid,key:v.key||undefined,bucket:root.bucket,prefix:v.prefix,access:v.access,seconds:+v.minutes*60,budgetBytes:+v.budget*mib})}>
    {(v,f)=><>
      <ErrorLine error={sandboxes.error||keys.error}/>
      <Facts entries={{存储桶:root.bucket}}/>
      <Text label="对象前缀" required maxLength={512} hint={"以 "+root.prefix+" 开头，以 / 结尾"} {...f("prefix")}/>
      <Select label="沙箱" required options={[["","选择沙箱"],...available.map(s=>[s.sandboxID,(s.metadata?.name?s.metadata.name+" · ":"")+s.sandboxID])]} {...f("sid")}/>
      <Select label="使用者" options={[["","仅本人"],...identities.map(k=>[k.id,(k.description||"API Key")+" · "+k.masked])]} {...f("key")}/>
      <Select label="允许操作" options={modes} {...f("access")}/>
      <div className={section}>
        <Text type="number" required min="1" max="64" label="累计传输额度（MiB）" {...f("budget")}/>
        <Text type="number" required min="1" max="1440" label="有效期（分钟）" {...f("minutes")}/>
      </div>
      {v.access!=="read"&&<p>导出的对象会保留在工作区。拥有此前缀读取权限的人也能查看私享沙箱导出的文件。</p>}
    </>}
  </Editor>
}

function transfer(open,g,item){
  const importing=!!item, verb=importing?"导入":"导出"
  open(close=><Editor title={verb+"文件"} close={close} confirm={verb} message={false}
    initial={{key:item?.key||"",path:"/home/user/"+(item?.key.split("/").pop()||"")}}
    save={v=>api(endpoint(g,importing?"import":"export"),{key:v.key,path:v.path,etag:item?.etag})}
    done={result=>open(end=><Modal title={verb+"完成"} close={end}>
      <Facts entries={{文件:result.path,对象:locationOf(g)+result.key,大小:bytes(result.size),"SHA-256":<CopyText code text={result.sha256}/>}}/>
    </Modal>)}>
    {(_,f)=><>
      <Facts entries={{沙箱:g.sid,前缀:locationOf(g)}}/>
      <Text required label="对象名" disabled={importing} placeholder="report.csv" {...f("key")}/>
      <Text required label="沙箱文件路径" {...f("path")}/>
      <p className={desc}>单个文件上限 1 MiB，同名目标不会被覆盖。</p>
      {!importing&&<p>导出后，工作区内拥有此前缀读取权限的人可查看文件。释放沙箱或撤销授权不会删除对象。</p>}
    </>}
  </Editor>)
}

function Browse({g,close}){
  const {open,revision}=useApp()
  const [history,setHistory]=useState([undefined])
  const [result,setResult]=useState({})
  useEffect(()=>{
    let live=true
    setResult({})
    api(endpoint(g,"list"),{limit:20,cursor:history.at(-1)}).then(data=>live&&setResult({data}),error=>live&&setResult({error}))
    return ()=>{live=false}
  },[history,revision,g])
  return <Modal title="浏览对象" width="lg" close={close}>
    <div className="break-all">{locationOf(g)}</div>
    <Data source={result}>{page=><>
      <Table rows={page.items} size={20} rowKey={r=>r.key} fixedLast empty="此前缀下暂无对象" columns={[
        ["对象名",r=><span className="block max-w-80 whitespace-normal break-all">{r.key}</span>],
        ["大小",r=>bytes(r.size)],["修改时间",r=>date(r.modified)],
        ["操作",r=>r.size>mib?<span className={desc}>超过 1 MiB</span>:<Link onClick={()=>transfer(open,g,r)}>导入</Link>],
      ]}/>
      {(history.length>1||page.cursor)&&<div className={line}>
        <Btn disabled={history.length===1} onClick={()=>setHistory(history.slice(0,-1))}>上一页</Btn>
        <Btn disabled={!page.cursor} onClick={()=>setHistory([...history,page.cursor])}>下一页</Btn>
      </div>}
    </>}</Data>
  </Modal>
}

export function ObjectStorage(){
  const {open,me}=useApp()
  const source=useData("s3",15)
  const root=source.data?.source
  function revoke(g){
    open(close=><Editor title="撤销对象授权" close={close} danger confirm="撤销" message="已撤销授权"
      save={()=>api("s3/"+g.id,null,"DELETE")}>
      <Facts entries={{前缀:locationOf(g),沙箱:g.sid,使用者:g.key||"本人"}}/>
      <p>撤销后不能再用此授权传输，已经交付的文件仍会保留。</p>
    </Editor>)
  }
  return <>
    <Header title="对象存储"><Refresh onClick={source.reload}/>{root&&<Btn primary onClick={()=>open(close=><Authorize root={root} close={close}/>)}><Plus/>新建授权</Btn>}</Header>
    <Data source={source}>{data=><>
      {root&&<CopyText code text={locationOf(root)}/>}
      {!root&&!data.grants.length?<Empty action={<CopyText code text={me.team}/>}>
        <div className="space-y-2 text-center">
          <p>当前工作区未接入对象存储</p>
          <p className={desc}>复制下方工作区 ID，通过内部运维渠道联系平台管理员，配置 S3 兼容存储桶、专属前缀和读写权限。</p>
        </div>
      </Empty>:
        <Table fixedLast rows={data.grants} empty="暂无对象授权" columns={[
          ["前缀 / 授权 ID",g=><div className="grid gap-1"><span>{g.prefix}</span><CopyText code text={g.id}/></div>],
          ["沙箱",g=><CopyText text={g.sid}/>],["使用者",g=>g.key?<CopyText text={g.key}/>:"本人"],
          ["允许操作",g=>access[g.access]],["已用 / 额度",g=>bytes(g.usedBytes)+" / "+bytes(g.budgetBytes)],
          ["到期时间",g=>date(g.expiresAt)],
          ["操作",g=><div className={line}>
            {g.mine&&g.access!=="write"&&<Link onClick={()=>open(close=><Browse g={g} close={close}/>)}>浏览</Link>}
            {g.mine&&g.access!=="read"&&<Link onClick={()=>transfer(open,g)}>导出</Link>}
            <Link danger onClick={()=>revoke(g)}>撤销</Link>
          </div>]
        ]}/>}
    </>}</Data>
  </>
}
