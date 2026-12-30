import { useState } from "react"
import { Plus, Terminal, X } from "@openai/apps-sdk-ui/components/Icon"
import { ConnectionGuide } from "./connect"
import { api, useApp, useData, useListState, ops, date, fmt, pct, duration, mb, bytes, contains, line, section, desc, Header, Btn, Data, Link, Menu, Table,
  Search, Select, Text, Toggle, Status, CopyText, Modal, Editor, Facts, Refresh, Tabs, query, ErrorLine, Reason, pairs, JsonBlock } from "./ui"
import { ResourceUse, ResizeFields } from "./resize"
import { Tools } from "./tools"
import { Desktop } from "./desktop"
import { Deliveries } from "./filetools"
import { Governance } from "./governance"
import { DebugKey } from "./keyscope"
import { LogTable, Trends } from "./observe"
import { AttachVolume, Mounts, Subtask, mountable, volumeOption } from "./session-actions"

export const shape = o=>({cpuCount:Number(o.cpuCount),memoryMB:Number(o.memoryMB),diskSizeMB:Number(o.diskSizeMB)})
export const spec = r=>[fmt(r.cpuCount,2)+" 核",mb(r.memoryMB),mb(r.diskSizeMB)].join(" / ")
const name = r=>r.metadata?.name || r.sandboxID
// 浅休眠仍占用运行配额，接口保持 running。展示与入口单独判断，查看详情不应触发唤醒。
const phase = r=>r.state==="running"&&r.sleepMode==="light"?"light":r.state
// 值班表格右侧的操作栏在滚动时保持固定。两行显示日期和时间，保留完整时间便于核对日志。
function LastActivity({value}) {
  const [day,time]=date(value,true).split(" ")
  return <span title={date(value)}>{time||"—"}{time&&<span className={desc+" block"}>{day}</span>}</span>
}
export const endpoint = r => "/sandboxes/"+r.sandboxID
export function Shape({ f, disabled=false, elastic=false, workspace=false }) {
  return <div className="grid sm:grid-cols-3 gap-3">
    <Text label={elastic?"CPU 下限（核）":"CPU（核）"} type="number" step=".25" min=".25" max="16" required disabled={disabled} {...f("cpuCount")}/>
    <Text label={elastic?"内存下限（MiB）":"内存（MiB）"} type="number" min="128" max="32768" required disabled={disabled} {...f("memoryMB")}/>
    {!workspace&&<Text label="磁盘（MiB）" type="number" min="16" max="204800" required disabled={disabled} {...f("diskSizeMB")}/>}
  </div>
}
export function PoolField({ f, onChange }) {
  const {me}=useApp()
  // 多池时标明执行环境，租户只看获授权的池，不暴露节点或内部超卖配置。
  const kind={local:"gVisor",probe_only:"仅探测"}
  const options=me.pools.map(p=>{
    const detail=me.pools.length>1&&kind[p.execution]
    return [p.id,[p.name,detail,!p.available&&"暂不可用"].filter(Boolean).join(" · "),!p.available]
  })
  return <Select label="资源池" {...f("poolID")} onChange={onChange||f("poolID").onChange} options={[["","自动选择"],...options]}/>
}
export function ports(value) {
  const list=String(value??"").split(/[,，\s]+/).filter(Boolean)
  if(list.some(v=>!/^\d{1,5}$/.test(v)||+v<1||+v>65535)) throw new Error("端口范围为 1 到 65535")
  return {allowedPorts:[...new Set(list.map(Number))]}
}
export function PortField(props) {
  return <Text label="允许预览的端口" placeholder="如 3000, 8000" hint="留空关闭预览。每次访问仍需授权。" {...props}/>
}
function outbound(v) {
  const targets=value=>[...new Set((value||"").split(/[,，\s]+/).filter(Boolean))]
  const allowOut=targets(v.allowOut),denyOut=targets(v.denyOut)
  // 同一目标仅允许一条规则，按请求头名称合并，避免重复配置静默覆盖凭证。
  const rules=Object.create(null)
  for(const row of v.headers||[]) {
    const target=row.target.trim().toLowerCase(),key=row.key.trim()
    const [rule]=rules[target]??=[{transform:{headers:Object.create(null)}}]
    const headers=rule.transform.headers
    if(Object.keys(headers).some(k=>k.toLowerCase()===key.toLowerCase()))throw new Error("同一出网目标的请求头名称重复")
    headers[key]=row.value
  }
  return {...(allowOut.length&&{allowOut}),...(denyOut.length&&{denyOut}),...(v.headers?.length&&{rules})}
}
export function Addons({ v,patch, template=false, networkOpen=false }) {
  const volumes=useData("volumes")
  const workspace=v.workspaceVolume?.id||""
  const used=(v.volumeMounts||[]).map(m=>m.name)
  // 自动选池时，先选的卷限定后续候选范围；共享卷只约束池，不绑定执行节点。
  const candidates=except=>{
    const selected=(volumes.data||[]).filter(r=>r.id!==except&&(r.id===workspace||used.includes(r.id)))
    const pool=v.poolID||selected[0]?.pool
    const node=selected.find(r=>r.type!=="shared")?.node
    return (volumes.data||[]).filter(r=>!selected.includes(r)&&mountable(r,pool,node))
  }
  const workspaces=candidates(workspace).filter(r=>!r.readOnly)
  const {owner}=useApp()
  const secrets=useData(template||!owner?null:"secrets")
  const env=v.env||[],mounts=v.volumeMounts||[]
  function put(key,i,field) {return {value:v[key][i][field]||"",onChange:value=>patch({[key]:v[key].map((r,n)=>n===i?{...r,[field]:value}:r)})}}
  return <div className="space-y-3">
    <ErrorLine error={volumes.error||secrets.error}/>
    <PortField value={v.ports} onChange={ports=>patch({ports})}/>
    {!template&&<details open={networkOpen||undefined} className="text-sm">
      <summary className="cursor-pointer font-medium">出网与凭证注入</summary>
      <div className="grid gap-3 mt-3">
        <div className={section}>
          <Text label="允许出网" placeholder="api.example.com, 203.0.113.10" value={v.allowOut} onChange={allowOut=>patch({allowOut})}/>
          <Text label="拒绝出网" placeholder="0.0.0.0/0" value={v.denyOut} onChange={denyOut=>patch({denyOut})}/>
        </div>
        <p className={desc}>多个目标用逗号分隔。注入请求头不会自动放行目标。建议指定 HTTPS 端口，如 api.example.com:443。</p>
        {v.headers?.map((row,i)=><div key={i} className="grid sm:grid-cols-3 gap-2 items-end">
          <Text label="注入目标" required placeholder="api.example.com:443" {...put("headers",i,"target")}/>
          <Text label="请求头名称" required {...put("headers",i,"key")}/>
          <div className="flex items-end gap-1">
            <Text label="完整请求头值" required type="password" autoComplete="off" {...put("headers",i,"value")}/>
            <Btn type="button" icon="移除请求头" quiet onClick={()=>patch({headers:v.headers.filter((_,n)=>i!==n)})}><X/></Btn>
          </div>
        </div>)}
        <div><Btn type="button" size="md" onClick={()=>patch({headers:[...(v.headers||[]),{target:"",key:"Authorization",value:""}]})}><Plus/>添加请求头</Btn></div>
      </div>
    </details>}
    {!template&&<div className={section}>
      <Select label="工作盘 · /home/user" value={workspace} disabled={used.length>=5}
        options={[["","新建本地私有卷"],...workspaces.map(volumeOption)]}
        onChange={workspaceVolume=>patch({workspaceVolume:workspaces.find(r=>r.id===workspaceVolume),keepWorkspace:false})}/>
      <div className="self-end py-2">{workspace?<span className={desc}>已有卷在实例释放后保留。</span>:
        <Toggle value={!v.keepWorkspace} onChange={remove=>patch({keepWorkspace:!remove})}>随实例释放工作盘</Toggle>}
      </div>
      {v.keepWorkspace&&<span className={desc}>释放时保留为 workspace-实例ID，同一时间仅能挂载到一个沙箱。</span>}
    </div>}
    {mounts.map((m,i)=><div className="flex flex-wrap gap-2 items-end" key={i}>
      <Select label="存储卷" required value={m.name} options={[["","选择存储卷"],...candidates(m.name).map(volumeOption)]}
        onChange={name=>patch({volumeMounts:mounts.map((r,j)=>j===i?{...r,name,readOnly:!!volumes.data?.find(a=>a.id===name)?.readOnly}:r)})}/>
      <Text label="挂载路径" required maxLength={80} placeholder="/mnt/data" pattern={"/mnt/(?!live$)[A-Za-z0-9_\\-]+"} {...put("volumeMounts",i,"path")}/>
      <span className="mb-2"><Toggle {...put("volumeMounts",i,"readOnly")} disabled={volumes.data?.find(r=>r.id===m.name)?.readOnly}>只读</Toggle></span>
      <Btn type="button" icon="移除挂载" quiet onClick={()=>patch({volumeMounts:mounts.filter((_,n)=>i!==n)})}><X/></Btn>
    </div>)}
    {env.map((row,i)=><div className="flex flex-wrap gap-2 items-end" key={i}>
      <Text label="变量名" required placeholder="NAME" maxLength={64} {...put("env",i,"name")}/>
      {row.secret?<Select label="密文引用" required options={{"":"选择密文",...pairs(secrets.data)}} {...put("env",i,"value")}/>:
        <Text label="变量值" required maxLength={2048} autoComplete="off" {...put("env",i,"value")}/>}
      <Btn type="button" icon="移除变量" quiet onClick={()=>patch({env:env.filter((_,n)=>i!==n)})}><X/></Btn>
    </div>)}
    <div className={line}>
      <Btn type="button" size="md" disabled={used.length+Number(!!workspace)>=5||!candidates().length} onClick={()=>patch({volumeMounts:[...mounts,{name:"",path:"/mnt/data",readOnly:false}]})}><Plus/>挂载卷</Btn>
      <Btn type="button" size="md" onClick={()=>patch({env:[...env,{}]})}><Plus/>环境变量</Btn>
      {!template&&owner&&<Btn type="button" size="md" disabled={!secrets.data?.length} onClick={()=>patch({env:[...env,{secret:true}]})}><Plus/>引用密文</Btn>}
    </div>
  </div>
}
export function extras(v) {
  const env=v.env||[]
  if (new Set(env.map(r=>r.name)).size!==env.length) throw new Error("环境变量名称重复")
  return {
    ...(v.env && {envVars:Object.fromEntries(env.filter(r=>!r.secret).map(r=>[r.name,r.value]))}),
    ...(env.some(r=>r.secret) && {secrets:Object.fromEntries(env.filter(r=>r.secret).map(r=>[r.name,r.value]))}),
    volumeMounts:v.volumeMounts||[], network:ports(v.ports),
  }
}
function tags(v){
  const rows=(v.tags||[]).map(({key,value})=>[key,value])
  if(v.name?.trim())rows.push(["name",v.name.trim()])
  if(new Set(rows.map(([k])=>k)).size!==rows.length || v.tags?.some(t=>t.key==="name"))throw new Error("标签名重复，名称请在实例名称中修改")
  return Object.fromEntries(rows)
}
function Options({v,f,patch,create=false}){
  const rows=v.tags||[]
  const input=(index,attr)=>({value:rows[index][attr],onChange:value=>patch({tags:rows.map((r,i)=>i===index?{...r,[attr]:value}:r)})})
  return <details className="text-sm">
    <summary className="cursor-pointer font-medium">标签与租期{rows.length?" · "+rows.length+" 个标签":""}</summary>
    <div className="grid gap-3 mt-3">
      <div className={section}>
        <Text label="调用后至少保留（秒）" type="number" min="1" max="604800" placeholder="不自动续期" {...f("renewOnActivitySeconds")}/>
        {create&&<Text label="创建后强制释放（秒）" type="number" min="1" max="2592000" placeholder="不设上限" {...f("maxLifetimeSeconds")}/>}
      </div>
      {create&&+v.maxLifetimeSeconds>0&&<p className="text-danger">到时释放实例。暂停、恢复和续期都不会延后释放时间。</p>}
      {rows.map((row,i)=><div className="grid grid-cols-[1fr_1.3fr_auto] items-end gap-2" key={i}>
        <Text label="标签名" required maxLength={120} {...input(i,"key")}/>
        <Text label="标签值" maxLength={512} {...input(i,"value")}/>
        <Btn type="button" icon="删除标签" quiet onClick={()=>patch({tags:rows.filter((_,n)=>i!==n)})}><X/></Btn>
      </div>)}
      {rows.length+(v.name?.trim()?1:0)<16&&<div><Btn quiet type="button" onClick={()=>patch({tags:[...rows,{key:"",value:""}]})}><Plus/>添加标签</Btn></div>}
    </div>
  </details>
}
function VersionField({template,v,patch,chosen}){
  const source=useData(template?.kind==="template"?"templates/"+template.id+"/versions":null)
  if(!source.data) return <ErrorLine error={source.error}/>
  const {versions,aliases,current}=source.data
  const usable=versions.filter(t=>!t.protected)
  function choose(value){
    const t=usable.find(row=>row.build===(aliases[value]||value||current))
    patch({...chosen(t),templateVersion:value,env:undefined})
  }
  const tags=Object.entries(aliases).filter(([,id])=>usable.some(t=>t.build===id))
  return <Select label="使用版本" value={v.templateVersion} onChange={choose} options={[
    ["","当前版本"],...tags.map(([a,id])=>[a,"别名 · "+a+" · "+id.slice(-8)]),
    ...usable.map(t=>[t.build,date(t.updatedAt)+" · "+t.build.slice(-8)])]}/>
}

function Creation({ source, close, networkOpen }) {
  const {notify,me}=useApp()
  const elastic=v=>me.autoscalingEngine==="local-cgroup"&&!v.snapshot&&v.elastic
  const builtin=useData("market")
  const custom=useData("templates")
  const snaps=useData("snapshots")
  const choices=[...(custom.data||[]),...(builtin.data||[]),...(snaps.data||[])].filter(t=>t.status==="ready"&&!t.protected&&(t.kind!=="snapshot"||(!t.restricted&&t.expiresAt>Date.now()/1000)))
  const chosen=t=>({...shape(t),workspaceVolume:null,keepWorkspace:false,headers:undefined,allowOut:"",denyOut:"",ports:(t.network?.allowedPorts||[]).join(", "),templateID:t.id,templateVersion:t.templateVersion||"",volumeMounts:t.volumeMounts||[],originalMounts:t.volumeMounts||[],snapshot:t.kind==="snapshot",cold:t.memory===false,visibility:t.kind==="snapshot"&&t.visibility==="private"?"private":"workspace",locked:t.kind==="snapshot"&&t.visibility==="private"})
  const [idempotency]=useState(()=>crypto.randomUUID())
  const initial={name:"",timeout:1800,idleSeconds:60,pausedRetentionSeconds:86400,autoPause:true,autoResume:true,protectBackground:true,poolID:"",...chosen(source||{id:"base",cpuCount:1,memoryMB:256,diskSizeMB:64})}
  async function save(v) {
    const config={templateID:v.templateID,metadata:tags(v),visibility:v.visibility,
      ...(v.maxLifetimeSeconds&&{maxLifetimeSeconds:+v.maxLifetimeSeconds}),...(v.renewOnActivitySeconds&&{renewOnActivitySeconds:+v.renewOnActivitySeconds}),
      timeout:+v.timeout,idleSeconds:+v.idleSeconds,pausedRetentionSeconds:+v.pausedRetentionSeconds,
      autoPause:v.autoPause,autoResume:v.autoResume,protectBackground:v.protectBackground,...(!v.snapshot && {...shape(v),poolID:v.poolID,...extras(v)})}
    // 初始规格与弹性下限共用同一组输入，快照恢复沿用原规格。
    if(elastic(v))config.autoscaling={
      min:{cpuCount:config.cpuCount,memoryMB:config.memoryMB},
      max:{cpuCount:+v.maxCPU,memoryMB:+v.maxMemory},
    }
    // 出网凭证只随创建请求发送，模板、快照恢复与预览端口沿用原逻辑。
    if(!v.snapshot)Object.assign(config.network,outbound(v))
    if(v.templateVersion)config.templateVersion=v.templateVersion
    // 未编辑的挂载由服务端按版本绑定的原卷 ID 解引用。
    // 工作盘只在新建时指定，已有命名卷无需保留标志，且必须整卷读写挂载。
    if(!v.snapshot&&v.workspaceVolume){
      delete config.diskSizeMB
      config.volumeMounts=[...v.volumeMounts,{name:v.workspaceVolume.id,path:"/home/user",readOnly:false}]
    }else if(!v.snapshot){
      if(JSON.stringify(config.volumeMounts)===JSON.stringify(v.originalMounts))delete config.volumeMounts
      if(v.keepWorkspace)config.keepWorkspace=true
    }
    const item=await api("/sandboxes",config,"POST",{"Idempotency-Key":idempotency})
    return item
  }
  return <Editor title="创建沙箱" close={close} width="lg" initial={initial} save={save} confirm="创建沙箱" message={false}
    done={r=>notify("已创建 "+name(r))}>
    {(v,f,patch)=><>
      <ErrorLine error={custom.error||builtin.error||snaps.error}/>
      <div className={section}>
        <Select label="沙箱模板或快照" required value={v.templateID} onChange={id=>patch({...chosen(choices.find(t=>t.id===id)),env:undefined})}
          options={choices.length?choices.map(t=>[t.id,(t.kind==="snapshot"?(t.memory===false?"只盘 · ":"完整 · "):"")+(t.title||t.name)]):[[v.templateID,source?.name||"Base Runtime"]]}/>
        <VersionField template={choices.find(t=>t.id===v.templateID)||source} {...{v,patch,chosen}}/>
        <Select label="会话权限" {...f("visibility")} disabled={v.locked} options={{workspace:"工作区协作",private:"仅自己"}}
          hint={v.visibility==="private"?"快照和克隆也仅自己可用。挂载卷、主动导出的交付物和用量按工作区共享。":undefined}/>
        <Text label="实例名称" placeholder="选填，默认显示实例 ID" maxLength={64} {...f("name")}/>
      </div>
      {me.autoscalingEngine==="local-cgroup"&&!v.snapshot&&<Toggle {...f("elastic")}>按负载自动调整 CPU 和内存</Toggle>}
      <Shape f={f} disabled={v.snapshot} elastic={elastic(v)} workspace={!!v.workspaceVolume}/>
      {elastic(v)&&<>
        <div className={section}>
          <Text label="CPU 上限（核）" type="number" step=".25" min={+v.cpuCount||.25} max="16" required {...f("maxCPU")}/>
          <Text label="内存上限（MiB）" type="number" min={+v.memoryMB||128} max="32768" required {...f("maxMemory")}/>
        </div>
        <p className={desc}>实例按下限启动，按上限预留配额。启用后无法手动调整规格。</p>
      </>}
      <div className={section}>
        <Text label="运行时长（秒）" type="number" required min="1" max="604800" {...f("timeout")}/>
        {!v.snapshot&&<PoolField f={f} onChange={poolID=>patch({poolID,...(v.workspaceVolume&&poolID&&poolID!==v.workspaceVolume.pool&&{workspaceVolume:null})})}/>}
        {v.autoPause && <Text type="number" label="空闲时长（秒）" min="1" max="604800" required {...f("idleSeconds")}/>}
        <Text type="number" label="暂停保留时长（秒）" min="1" max="604800" required {...f("pausedRetentionSeconds")}/>
      </div>
      <div className="flex flex-wrap gap-x-6 gap-y-3">
        <Toggle {...f("autoPause")}>空闲或到期自动暂停</Toggle>
        <Toggle {...f("autoResume")}>请求自动唤醒</Toggle>
        {v.autoPause&&<Toggle {...f("protectBackground")}>后台任务执行时保活</Toggle>}
      </div>
      {!v.autoPause && <p className="text-danger">关闭自动暂停后，到期将直接释放沙箱。</p>}
      <Options create {...{v,f,patch}}/>
      {v.snapshot?<p className={desc}>{v.cold?"恢复工作盘后重新启动，内存和临时目录会清空。":"恢复内存、进程和工作盘。"}{v.volumeMounts.length>0&&"外部卷挂载当前数据。"}</p>:<Addons {...{v,patch,networkOpen}}/>}
    </>}
  </Editor>
}

export function Instances() {
  const {open,me,go,params,operate,writable}=useApp()
  const source=useData("sandboxes",4)
  const [q,setQ]=useListState("q",params.get("q")||"")
  const [state,setState]=useListState("state",params.get("state")||"")
  const [template,setTemplate]=useListState("template")
  const create=useCreate()
  const rows=source.data||[]
  // 运维总览的活跃数使用 Session::active 口径，包含浅休眠及切换中仍保留配额的实例。
  const matchState=r=>state==="active"?!["paused","failed","deleted"].includes(r.state):!state||state===phase(r)
  const selected=rows.filter(r=>matchState(r)&&(!template||r.templateID===template)&&
    contains(q,r.sandboxID,r.templateName,r.templateID,r.clientID,r.node,r.pool,r.account,name(r)))
  const detail=r=>open(close=><Info row={r} close={close}/>)
  const act=(r,action)=>open(close=><Action {...{action,close}} row={r}/>)
  function operations(r) {
    const live=phase(r)==="running",light=phase(r)==="light",ok=(live||r.state==="paused")&&!r.trial
    if(!writable&&!operate)return <div className={line}><Link onClick={()=>detail(r)}>查看</Link>
      {!ops&&live&&r.browser&&<Link onClick={()=>open(close=><Tools row={r} close={close}/>)}>浏览器</Link>}
    </div>
    const item=(action,danger)=>[titles[action],()=>act(r,action),danger&&"danger"]
    const items=[
      !ops&&live&&ok&&["运行子任务",()=>open(close=><Subtask row={r} close={close}/>)],
      !ops&&live&&ok&&(r.volumeMounts.length
        ?["管理存储卷",()=>open(close=><Info row={r} initialTab="settings" close={close}/>)]
        :["挂载存储卷",()=>open(close=><AttachVolume row={r} close={close}/>)]),
      !ops&&me.access==="owner"&&live&&ok&&r.visibility!=="private"&&!r.envNames?.length&&["临时调试",()=>open(close=><DebugKey sid={r.sandboxID} close={close}/>)],
      !ops&&light&&item("pause"),ok&&!r.autoscaling&&item("resize"),r.state==="running"&&!r.trial && item("renew"),ok && item("snapshot"),
      !ops&&ok && item("fork"),!ops&&ok && item("update"),
      ops&&item("reconcile"),!ops&&["监控指标",()=>go("monitor",{sid:r.sandboxID})],
      ["关联事件",()=>go(ops?"audit":"events",{q:r.sandboxID})],
      !ops&&!r.trial&&item("delete",true),
    ]
    return <div className="flex items-center gap-3">
      {!ops&&ok&&(live||r.lifecycle.autoResume)?<Link onClick={()=>open(close=><Tools row={r} close={close}/>)}>工具</Link>:<Link onClick={()=>detail(r)}>详情</Link>}
      {ok&&<Link onClick={()=>act(r,live?"pause":"connect")}>{live?"暂停":"恢复"}</Link>}
      {light&&<Link onClick={()=>act(r,"connect")}>唤醒</Link>}
      <Menu label={"更多操作 "+name(r)} items={items}/>
    </div>
  }
  const title=ops?"沙箱排查":"沙箱实例"
  return <>
    <Header title={title} hint={ops?"全部租户":undefined}>
      <Refresh onClick={source.reload}/>
      {(ops||writable)&&<Btn onClick={()=>open(close=><Governance close={close}/>)}>数据治理</Btn>}
      {writable&&<Btn onClick={()=>open(close=><Deliveries close={close}/>)}>交付物</Btn>}
      {writable&&<Btn primary onClick={()=>create()}><Plus/>创建沙箱</Btn>}
    </Header>
    {!ops&&me.account.blocked&&<p role="alert">此账号已限制新增。现有实例可以缩容和释放。</p>}
    <div className={line}>
      <Search value={q} onChange={setQ} placeholder={ops?"搜索沙箱、租户、工作区或执行进程":"搜索名称、沙箱 ID 或模板"}/>
      <Select value={state} onChange={setState} aria-label="实例状态" options={{"":"全部状态",...(ops&&{active:"活跃实例"}),running:"运行中",light:"浅休眠",paused:"已暂停",failed:"失败",interrupted:"中断待处理",resizing:"变配中",pausing:"暂停中",resuming:"恢复中",starting:"创建中"}}/>
      <Select value={template} onChange={setTemplate} aria-label="筛选沙箱模板" options={{"":"全部沙箱模板",...Object.fromEntries(rows.map(r=>[r.templateID,r.templateName]))}}/>
    </div>
    <Data source={source}>{()=> <Table remember="sandboxes" rows={selected} fixedLast
      empty={q||state||template?"没有匹配的沙箱":<><span>暂无沙箱实例</span>
        {!ops&&me.access==="owner"&&<p className="mt-2"><Link onClick={()=>open(close=><ConnectionGuide close={close}/>)}>接入示例</Link></p>}</>} columns={[
      ["实例名称 / ID",r=><div className="min-w-40">
        <Link onClick={()=>detail(r)}><span className="block truncate max-w-52" title={name(r)}>{name(r)}</span></Link>
        {r.visibility==="private"&&<span className={desc}>{ops?"创建者独享":"仅自己"}</span>}
        {r.metadata?.name?<p className={desc}><CopyText text={r.sandboxID} code/></p>:<CopyText compact text={r.sandboxID}/>}
      </div>],
      ["状态",r=><>
        <Status value={phase(r)}>{r.prewarming?"预热中":r.trial?"模板构建":null}</Status>
        {phase(r)==="light"&&<p className={desc}>保留资源 · 继续计费</p>}
        {r.state==="paused"&&<p className={desc}>恢复点 {bytes(r.snapshotBytes)}</p>}
      </>],
      ops&&["租户 / 工作区",r=><div className="max-w-36">
        <Link onClick={()=>go("accounts",{q:r.account})}><span className="block max-w-36 truncate" title={r.account}>{r.account}</span></Link>
        <p className={desc+" truncate"} title={r.clientID}>{r.clientID}</p>
      </div>],
      [ops?"执行进程":"沙箱模板",r=>ops?<Link onClick={()=>go("pools",{tab:"nodes",q:r.node})}>{r.node}</Link>:r.templateName],
      ["规格",r=><>{fmt(r.cpuCount,2)} 核 · {mb(r.memoryMB)}<p className={desc}>磁盘 {mb(r.diskSizeMB)}</p></>],
      ops?["内存使用率",r=>pct(r.actual?.memoryPercent==null?null:r.actual.memoryPercent/100)]:["命名快照","snapshotCount",r=>r.snapshotCount],
      ["累计运行",r=>duration(r.computeSeconds),r=>r.computeSeconds],
      [ops?"最近活动":"创建时间",r=>ops?<LastActivity value={r.last}/>:date(r.created,true),r=>ops?r.last:r.created],
      ["操作",operations],
    ]}/>}</Data>
  </>
}
export function useCreate() {
  const {open}=useApp()
  return (source,networkOpen=false)=>open(close=><Creation {...{source,close,networkOpen}}/>)
}
function Startup({data}) {
  const {layer,stagesMs:stages,workerMs,queueMs,prewarmMs}=data
  const runtime=layer==="warm"?"就绪检查与初始化":layer==="snapshot"?"快照加载与恢复":"运行时启动"
  // 只展示服务端已测量的固定字段，历史实例没有分段时仍能查看总耗时。
  const rows=[["镜像准备",stages.image],["存储卷挂载",stages.mounts],["环境准备",stages.environment],[runtime,stages.runtime]]
  return <section aria-label="启动阶段" className="grid gap-3 text-sm">
    <div className={line}><strong>启动阶段</strong>
      {queueMs!=null&&<span className={desc}>实例锁等待 {fmt(queueMs)} ms</span>}
      {layer==="warm"&&prewarmMs!=null&&<span className={desc}>预热准备（另计） {fmt(prewarmMs)} ms</span>}
    </div>
    <dl className="grid grid-cols-[max-content_1fr_max-content] items-center gap-x-4 gap-y-2">
      {rows.map(([label,ms])=>ms!=null&&<div key={label} className="contents">
        <dt>{label}</dt><dd className="col-span-2 grid grid-cols-subgrid items-center">
          <div className="rounded-full bg-surface-secondary h-1.5"><div className="h-full rounded-full bg-current" style={{width:(workerMs?100*ms/workerMs:0)+"%"}}/></div>
          <span className="text-right tabular-nums">{fmt(ms)} ms</span>
        </dd>
      </div>)}
    </dl>
  </section>
}
function Info({ row, close, initialTab="summary" }) {
  const {open,go,writable,me}=useApp()
  const [tab,select]=useState(initialTab)
  const source=useData("sandboxes/"+row.sandboxID,5)
  const r=source.data||row
  // 只显示当前账号可见的资源池信息，未知后端不推断为本机。
  const execution=me.pools?.find(p=>p.id===r.pool)?.execution
  const live=phase(r)==="running",light=phase(r)==="light"
  const activity=useData(!ops&&writable&&tab==="summary"&&live?endpoint(r)+"/activity":null,5)
  const history=useData(["events","requests"].includes(tab)?tab+"?"+query({q:r.sandboxID,range:86400}):null,8)
  const monitor=useData(tab==="monitor"?"monitor?"+query({sid:r.sandboxID,range:3600}):null,8)
  if(source.error)return <Modal title="实例详情" close={close}><ErrorLine error={source.error}/><Btn onClick={source.reload}>重试</Btn></Modal>
  return <Modal title={name(r)} width="xl" close={close}>
    <Tabs value={tab} onChange={select} options={{summary:"实例详情",monitor:"资源监控",events:"生命周期",requests:"关联请求",...(ops?{snapshots:"快照"}:{settings:"环境配置"})}}/>
    {tab==="summary"?<>
      <div className="flex flex-wrap items-center gap-3"><Status value={phase(r)}/><CopyText code text={r.sandboxID}/>
        {light&&<span className={desc}>进程已冻结，资源保留并继续计费</span>}
        {light&&writable&&<Btn size="sm" onClick={()=>open(end=><Action row={r} action="connect" close={end}/>)}>唤醒</Btn>}
        {(ops||writable)&&<Btn size="sm" onClick={()=>open(end=><Governance sid={r.sandboxID} close={end}/>)}>删除计划</Btn>}
        {writable&&live&&!r.trial&&<Btn size="sm" onClick={()=>open(end=><Tools row={r} close={end}/>)}><Terminal/>工具</Btn>}
        {!ops&&!writable&&r.desktop&&live&&<Btn size="sm" onClick={()=>open(end=>
          <Modal title="Linux Desktop" width="xl" close={end}><Desktop sid={r.sandboxID} readOnly/></Modal>)}>查看桌面</Btn>}
      </div>
      <div className="grid md:grid-cols-2 gap-x-5 gap-y-3">
        <Facts entries={{
          "沙箱模板":r.templateName,所属账号:r.account,工作区:r.clientID,会话权限:r.visibility==="private"?"创建者独享":"工作区协作",资源池:r.pool,
          执行环境:({local:"gVisor"})[execution],执行进程:ops?r.node:undefined,
          "运行时进程":typeof r.populated==="boolean"?(r.populated?"存在":"已释放"):"未核实",累计计算:duration(r.computeSeconds),
          恢复点占用:r.state==="paused"||r.snapshotBytes?bytes(r.snapshotBytes):undefined,工具调用:r.calls,代次:r.generation,资源版本:r.revision,
        }}/>
        <Facts entries={{
          启动方式:r.startup&&(({warm:"空白实例预热",image:"镜像启动",snapshot:"快照恢复"})[r.startup.layer]),
          预热池:r.prewarming||r.trial?undefined:({warm:"命中",image:"未命中"})[r.startup?.layer],
          执行端启动耗时:r.startup?.workerMs!=null?fmt(r.startup.workerMs)+" ms":undefined,
          周期任务:r.periodic&&(r.periodic.nextAt?"下次 "+date(r.periodic.nextAt):"已停止"),
          创建时间:date(r.created),最近调用:date(r.last),运行到期:r.state==="running"?date(r.endAt):undefined,
          保留至:r.expiresAt?date(r.expiresAt):undefined,空闲暂停:r.lifecycle.onTimeout==="pause"?duration(r.idleSeconds):"已关闭，到期释放",
          强制释放:r.lifecycle.releaseAt?date(r.lifecycle.releaseAt):undefined,调用后续期:r.lifecycle.renewOnActivitySeconds?duration(r.lifecycle.renewOnActivitySeconds):undefined,
          保活任务:activity.data?.busy&&r.protectBackground?(activity.data.jobs.map(j=>(j.kind==="pty"?"终端":"后台任务")+" #"+j.pid).join("、")||"执行中"):undefined,
          按需唤醒:r.lifecycle.autoResume?"已开启":"已关闭",执行中:r.inflight?"是":"否",
          进程数:r.actual?.pidsLimit?r.actual.pids+" / "+r.actual.pidsLimit:r.actual?.pids,OOM次数:r.actual?.oom,
        }}/>
      </div>
      {r.startup?.stagesMs&&<Startup data={r.startup}/>}
      {r.autoscaling&&<Facts entries={{
        自动弹性下限:r.autoscaling.min.cpuCount+" 核 · "+r.autoscaling.min.memoryMB+" MiB",
        配额上限:r.autoscaling.max.cpuCount+" 核 · "+r.autoscaling.max.memoryMB+" MiB",
      }}/>}
      <ResourceUse row={r} loading={!source.data}/>
      {ops&&<div className={line}><Btn onClick={()=>go("pools",{tab:"pools",q:r.pool})}>查看资源池</Btn><Btn onClick={()=>go("accounts",{q:r.account})}>查看租户</Btn></div>}
    </>:tab==="settings"?<Facts entries={{
      环境变量:r.envNames.join("、")||"未设置",网络:r.allowInternetAccess?"允许公网访问":r.network?.allowOut?.length?"按出网规则放行":"隔离网络",存储卷:<Mounts row={r} active={!!source.data&&writable&&live&&!r.trial}/>,
      元数据:<JsonBlock value={r.metadata}/>,来源快照:r.sourceSnapshot||undefined,模板版本:r.build||"内置",运行镜像摘要:r.imageDigest&&<CopyText text={r.imageDigest} code/>,
      只读应用制品摘要:r.artifactDigest&&<CopyText text={r.artifactDigest} code/>||undefined,
    }}/>:tab==="snapshots"?<Table rows={r.snapshots||[]} columns={[["快照","id"],["状态",s=><Status value={s.status}/>],["大小",s=>bytes(s.size)],["到期",s=>date(s.expiresAt)]]}/>:
      tab==="monitor"?<Data source={monitor}>{d=><Trends data={d}/>}</Data>:<Data source={history}>{rows=><LogTable tab={tab} rows={rows} compact/>}</Data>}
  </Modal>
}

const titles={pause:"暂停",connect:"恢复",resize:"调整规格",renew:"续期",snapshot:"创建快照",update:"实例设置",delete:"释放",reconcile:"状态核对",fork:"克隆沙箱"}
function Action({ row:r, action, close }) {
  const {notify,open}=useApp()
  const light=phase(r)==="light"
  const title=action==="connect"&&light?"唤醒":titles[action]
  const [branchID]=useState(()=>crypto.randomUUID())
  const initial={...shape(r),timeout:r.timeout,autoPause:r.lifecycle.onTimeout==="pause",idleSeconds:r.idleSeconds,autoResume:r.lifecycle.autoResume,protectBackground:r.protectBackground,ports:(r.network?.allowedPorts||[]).join(", "),
    tags:Object.entries(r.metadata||{}).filter(([key])=>key!=="name").map(([key,value])=>({key,value})),renewOnActivitySeconds:r.lifecycle.renewOnActivitySeconds||"",
    name:action==="update"?r.metadata?.name||"":"",retentionSeconds:86400,count:1,mode:r.pauseMode||"full"}
  async function save(v) {
    const path=endpoint(r)
    const body={
      pause:{mode:v.mode},
      resize:shape(v),renew:{timeout:+v.timeout},snapshot:{...(v.name&&{name:v.name}),mode:v.mode,retentionSeconds:+v.retentionSeconds},
      update:{...(action==="update"&&{metadata:tags(v),expectedRevision:r.revision,renewOnActivitySeconds:+v.renewOnActivitySeconds}),autoPause:v.autoPause,autoResume:v.autoResume,protectBackground:v.protectBackground,network:action==="update"?ports(v.ports):undefined,idleSeconds:+v.idleSeconds},
      fork:{count:+v.count,timeout:+v.timeout,mode:v.mode},
    }[action]||{}
    if(ops) return api("sandboxes/"+r.sandboxID+"/actions",{...body,action,reason:v.reason,revision:r.revision})
    if(action==="fork")return api(path+"/fork",body,"POST",{"Idempotency-Key":branchID})
    if(action==="delete")return api(path,null,"DELETE")
    if(action==="resize")return api(path+"/resources",{...body,expected:shape(r)},"PATCH")
    if(action==="update")return api(path,body,"PATCH")
    return api(path+"/"+({renew:"timeout",snapshot:"snapshots"}[action]||action),body)
  }
  function done(result,v){
    if(action==="fork") {
      open(close=><Modal title="克隆结果" {...{close}}><Table rows={result} columns={[
        ["实例 ID",r=><CopyText text={r.sandbox?.sandboxID}/>],["结果",r=>r.error?.message||"创建成功"],
      ]}/></Modal>)
    }else notify(action==="pause"&&v.mode==="light"?"已进入浅休眠":title+"成功")
  }
  return <Editor {...{title,close,initial,save,done}} width={action==="resize"?"lg":undefined} danger={action==="delete"} confirm={title} message={false}>
    {(v,f,patch)=><>
      <Facts entries={{实例:name(r),沙箱ID:<CopyText text={r.sandboxID} code/>,当前规格:action==="resize"?undefined:spec(r),租户:r.account}}/>
      {action==="resize"&&<ResizeFields row={r} values={v} fields={f}/>}
      {action==="pause"&&!ops&&<Select label="暂停模式" {...f("mode")}
        options={{full:"完整 · 内存与工作盘",filesystem:"只盘 · 冷启动",...(!light&&{light:"浅休眠 · 保留计算资源"})}}/>}
      {action==="pause"&&(v.mode==="light"?<p>冻结进程，保留计算资源并继续计费。现有连接和端口分享会关闭。</p>:
        v.mode==="filesystem"?<p className="text-danger">将丢弃进程、内存变量和临时目录。需手动恢复，工作盘保留。</p>:
          <p>保留内存和工作盘，释放计算资源。下次访问{r.lifecycle.autoResume?"将自动唤醒":"前需手动恢复"}。</p>)}
      {action==="connect"&&light&&<p>解除浅休眠，继续运行原有进程。</p>}
      {action==="connect"&&r.pauseMode==="filesystem"&&<p>从保留的工作盘冷启动，重新运行模板启动命令。</p>}
      {action==="delete"&&<div className="space-y-2">
        <p className="text-danger">释放后无法恢复实例内存。{r.keepWorkspace?<>工作盘将保留为 <code>workspace-{r.sandboxID}</code>，同一时间仅能挂载到一个沙箱。</>:r.volumeMounts?.some(m=>m.path==="/home/user")?"已有卷在实例释放后保留。":r.keepWorkspace===false&&"私有工作盘将被删除。"}独立存储卷、命名快照、交付物、备份与审计记录单独保留。</p>
        <Link onClick={()=>open(end=><Governance sid={r.sandboxID} close={end}/>)}>查看删除计划</Link>
      </div>}
      {action==="renew"&&<Text type="number" label="从现在起保留（秒）" min="1" max="604800" required {...f("timeout")}/>}
      {r.browser&&["fork","snapshot"].includes(action)&&<p className={desc}>为避免复制登录态，请在实例运行时先关闭浏览器。</p>}
      {action==="fork"&&<Text type="number" label="克隆数量" min="1" max="8" required {...f("count")}/>}
      {!ops&&["snapshot","fork"].includes(action)&&<Select label="快照模式" {...f("mode")} disabled={r.pauseMode==="filesystem"}
        options={{full:"完整 · 内存与工作盘",filesystem:"只盘 · 冷启动"}}
        hint={(v.mode==="filesystem"?"新实例不保留进程、内存变量和临时目录。":"")+(r.volumeMounts?.length?"新实例获得独立的 /home/user。/mnt 下的卷沿用原卷，读取当前数据。":"")}/>}
      {action==="snapshot"&&!ops&&<>
        <Text label="快照名称" placeholder="可选，如 baseline:v1" {...f("name")}/>
        <Text label="保留时长（秒）" type="number" required min="60" max="2592000" {...f("retentionSeconds")}/>
      </>}
      {action==="update"&&<>
        <PortField {...f("ports")}/>
        <Text label="实例名称" maxLength={64} {...f("name")}/>
        <Options {...{v,f,patch}}/>
        <Toggle {...f("autoPause")}>空闲或到期时自动暂停</Toggle>
        {v.autoPause&&<Toggle {...f("protectBackground")}>后台任务执行时避免空闲暂停</Toggle>}
        <Toggle {...f("autoResume")}>请求自动唤醒</Toggle>
        {v.autoPause?<Text label="空闲时长（秒）" type="number" min="1" max="604800" required {...f("idleSeconds")}/>:<p className="text-danger">到期将释放实例。</p>}
      </>}
      {ops&&<Reason {...f("reason")}/>}
    </>}
  </Editor>
}
