import { useState } from "react"
import { Plus, Settings } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, useData, useListState, ops, date, fmt, contains, line, section, desc, Header, Btn, Data, Meter, Link, Menu, Table, Stats, Empty,
  Search, Select, Text, Reason, Status, Toggle, CopyText, Modal, Editor, Secret, Facts, Refresh, Tabs } from "./ui"

export const metrics = {
  sessions:"沙箱总数", active:"运行中沙箱", templates:"自定义模板", cpuCount:"运行 CPU（核）", memoryMB:"运行内存（MiB）",
  diskSizeMB:"工作盘总量（MiB）", concurrency:"并发请求", coresPerMinute:"每分钟新增 vCPU", snapshots:"快照数",
  volumes:"存储卷数",volumeMB:"存储卷容量（MiB）",keys:"API Key 数",domains:"自定义域名",teams:"工作区数",
}
const classes = {createConcurrency:"创建并发",restoreConcurrency:"连接与恢复并发",commandConcurrency:"命令与工具并发",watchConcurrency:"监听并发",snapshotConcurrency:"快照与分叉并发"}
const step = k => k==="cpuCount"?.25:1
const stage = r => r.status==="approved" && r.result<r.target?"partial":r.status
const states = {pending:"待审批",approved:"已通过",partial:"部分通过",rejected:"已驳回",withdrawn:"已撤回"}

function Apply({ data, field, close }) {
  const current = data.limits[field], max = data.max[field]
  return <Editor {...{close}} title="申请调整配额" initial={{target:Math.min(max,current*2)}} confirm="提交申请" message="申请已提交"
    save={v=>api("applications",{metric:field,reason:v.reason,target:Number(v.target)})}>
    {(_,f)=><>
      <Facts entries={{配额项:metrics[field],生效范围:"账号下所有工作区",已使用:fmt(data.usage[field],2),当前配额:fmt(current,2)}}/>
      <Text label="申请后的配额" type="number" required step={step(field)} min={current+step(field)} max={max} {...f("target")} hint={"最高可申请 "+fmt(max)}/>
      <Text label="申请原因" required maxLength={300} multiline={3} placeholder="预计峰值、使用场景或扩容计划" {...f("reason")}/>
    </>}
  </Editor>
}

function TeamLimit({data,team,field,close}) {
  const inherited = field in classes ? team.limits.concurrency : data.limits[field]
  const previous = team.overrides[field] ?? null
  const reserved = team.limits.reservedActive
  const path = (ops?"accounts/"+data.account+"/":"")+"teams/"+team.id+"/quota"
  const amount = v=>v.target===""?null:Number(v.target)
  function save(v) {
    const limits={[field]:amount(v)}, expected={[field]:previous}
    if (field==="active") {
      limits.reservedActive=Number(v.reserved)||null
      expected.reservedActive=team.overrides.reservedActive??null
    }
    return api(path,{limits,expected,reason:v.reason},"PATCH")
  }
  return <Editor title="调整工作区配额" close={close} initial={{target:previous??"",reserved}} confirm="保存"
    disabled={v=>amount(v)===previous&&Number(v.reserved)===reserved} message="工作区配额已更新" save={save}>
    {(v,f,patch)=><>
      <Facts entries={{工作区:team.name,配额项:metrics[field]||classes[field],已使用:fmt(team.usage[field],2),
        [field in classes?"工作区并发上限":"账号总额"]:fmt(inherited,2)}}/>
      <Text label="工作区上限" type="number" min={0} max={inherited} step={field==="coresPerMinute"?.25:step(field)}
        placeholder={"继承上限 "+fmt(inherited,2)} {...f("target")}/>
      {v.target!=="" && <Link onClick={()=>patch({target:""})}>恢复继承</Link>}
      {field==="active"&&<Text label="预留运行名额" type="number" min={0} max={amount(v)??inherited} step={1}
        hint="仅预留账号内的运行名额，实际启动仍需足够的 CPU、内存和节点容量。" {...f("reserved")}/>}
      {amount(v)!=null&&amount(v)<team.usage[field]&&<p className={desc}>现有任务会继续运行，用量降到上限以下后可新增。</p>}
      {ops && <Reason {...f("reason")}/>}
    </>}
  </Editor>
}

export function QuotaTable({ data, pending = [], allow = false }) {
  const {open,root,owner}=useApp()
  const [q,setQ]=useListState(!ops&&"quota.q")
  const [scope,setScope]=useListState(!ops&&"quota.scope")
  const team=data.teams.find(t=>t.id===scope)
  const {usage:used,limits}=team||data
  const names=team?{...metrics,...classes}:metrics
  const adjust = k=>open(close=>team?<TeamLimit {...{data,team,field:k,close}}/>:<Apply {...{data,field:k,close}}/>)
  // 工作区可用量同时受账号剩余额度和本工作区并发约束。
  function available(k) {
    const parent=k in classes?"concurrency":k
    const held=team&&k==="active"?used.heldActive:0
    return Math.max(0,Math.min(limits[k]-used[k],limits[parent]-used[parent],data.limits[parent]-data.usage[parent]-held))
  }
  const rows=Object.keys(names).filter(k=>k in limits && contains(q,k,names[k]))
  const source=k=>team?(k in team.overrides?"自定义":k in classes?"工作区并发":"账号总额"):fmt(data.defaults[k],2)
  const name=k=><><span>{names[k]}</span>{team&&k==="active"&&limits.reservedActive>0&&<p className={desc}>预留 {limits.reservedActive} 个名额</p>}</>
  const meter=k=><Meter used={used[k]} total={limits[k]} format={v=>fmt(v,2)}/>
  const canEdit=team?(root||owner):allow
  const action=k=>team?<Link aria-label={"调整工作区"+names[k]} onClick={()=>adjust(k)}>调整</Link>:
    pending.some(r=>r.metric===k && r.status==="pending")?<Status value="pending"/>:
      limits[k]<data.max[k]?<Link aria-label={"申请调整"+names[k]} onClick={()=>adjust(k)}>申请调额</Link>:"已达上限"
  return <div className="space-y-4">
    <div className={line}>
      <div className="min-w-0 max-w-full"><Select aria-label="配额范围" value={scope} onChange={setScope}
        options={[["","账号总额"],...data.teams.map(t=>[t.id,"工作区 · "+t.name])]}/></div>
      <Search placeholder="搜索配额项" value={q} onChange={setQ}/>
    </div>
    <div className="hidden sm:block"><Table remember={!ops&&"quota"} rows={rows} rowKey={k=>k} size={15} columns={[
      ["配额项",name],[team?"上限来源":"默认值",source],["已用 / 配额",meter,k=>used[k]/(limits[k]||1)],
      ["可用",k=>fmt(available(k),2)],canEdit&&["操作",action],
    ]}/></div>
    <div className="sm:hidden divide-y divide-subtle">
      {!rows.length&&<Empty/>}
      {rows.map(k=><div key={k} className="space-y-2 py-4">
        <div className="flex items-center justify-between gap-3"><div className="font-medium">{name(k)}</div>{canEdit&&action(k)}</div>
        {meter(k)}
        <div className={"flex justify-between "+desc}><span>{team?"":"默认值 "}{source(k)}</span><span>可用 {fmt(available(k),2)}</span></div>
      </div>)}
    </div>
  </div>
}

function Application({ item:r, close }) {
  const {review}=useApp()
  const can = r.status==="pending" && (review || !ops)
  // 租户侧展示审批角色，具体值班身份仅供管理端核对。
  const reviewer=!ops&&r.reviewer?.startsWith("operator/")?"平台审批员":r.reviewer
  const details=<Facts entries={{
    申请单号:<CopyText code text={r.id}/>,租户:ops?r.title:undefined,工作区:r.teamName,配额项:metrics[r.metric],申请时间:date(r.created),
    "申请时用量":fmt(r.used,2),"原配额 → 申请值":fmt(r.current_value,2)+" → "+fmt(r.target,2),原因:r.reason,状态:<Status value={stage(r)}/>,
    ...(!can && r.reviewed && {处理时间:date(r.reviewed),处理结果:fmt(r.result,2),处理人:reviewer,审批意见:r.review}),
  }}/>
  if(!can)return <Modal title="申请详情" {...{close}}>{details}</Modal>
  if(!ops)return <Editor title="申请详情" {...{close}} confirm="撤回申请" danger save={()=>api("applications/"+r.id+"/withdraw",{})} message="已撤回">{details}</Editor>
  return <Editor title="审批配额" {...{close}} initial={{status:"approved",approved:r.target}}
    save={v=>api("applications/"+r.id,{...v,approved:Number(v.approved)})} confirm="提交审批" message="审批结果已生效">
    {(v,f)=><>{details}
      <div className={section}>
        <Select label="处理方式" options={{approved:"通过",rejected:"驳回"}} {...f("status")}/>
        {v.status==="approved" && <Text label="批准后的配额" type="number" required min={r.current_value+step(r.metric)} max={r.target} step={step(r.metric)} {...f("approved")}/>}
        <Text wide label="审批意见" multiline={3} required maxLength={300} {...f("review")}/>
      </div>
    </>}
  </Editor>
}
export function Applications({ rows }) {
  const {open,review}=useApp()
  const [state,status]=useListState(!ops&&"applications.state",ops?"pending":"")
  const [q,setQ]=useListState(!ops&&"applications.q")
  const see=r=>open(close=><Application item={r} close={close}/>)
  return <div className="space-y-4">
    <div className={line}>
      <Select aria-label="申请状态" value={state} onChange={status} options={{"":"全部状态",...states}}/>
      <Search value={q} onChange={setQ} placeholder={ops?"搜索租户、配额或申请单":"搜索配额或申请单"}/>
    </div>
    <Table remember={!ops&&"applications"} rows={rows.filter(r=>(!state||state===stage(r)) && contains(q,r.title,r.login,r.teamName,r.id,r.reason,metrics[r.metric]))}
      empty={state==="pending"?"没有待审批的申请":"暂无相关申请"} columns={[
      ops && ["租户",r=><>{r.title}<p className={desc}>{r.teamName}</p></>],
      ["配额项",r=><Link onClick={()=>see(r)}>{metrics[r.metric]}</Link>],
      ["使用量","used"],["原配额 → 申请值",r=>fmt(r.current_value,2)+" → "+fmt(r.target,2)],["生效值",r=>fmt(r.result,2)],
      ["状态",r=><Status value={stage(r)}/>],["提交时间",r=>date(r.created,true),r=>r.created],
      ["操作",r=><Link onClick={()=>see(r)}>{r.status==="pending"?(ops?review?"审批":"查看":"查看与撤回"):"详情"}</Link>],
    ]}/>
  </div>
}
export function Reviews() {
  const source=useData("applications",8)
  return <><Header title="配额审批" hint={source.data?"待审批 "+source.data.filter(r=>r.status==="pending").length:""}><Refresh onClick={source.reload}/></Header>
    <Data source={source}>{rows=><Applications rows={rows}/>}</Data></>
}
function Defaults({ close }) {
  const source=useData("quotas")
  return !source.data?<Modal title="默认配额" close={close}><Data source={source}/></Modal>:
    <Editor title="新租户默认配额" {...{close}} width="lg" initial={source.data.limits} confirm="保存"
      save={v=>api("quotas",{limits:Object.fromEntries(Object.keys(metrics).map(k=>[k,Number(v[k])])),reason:v.reason},"PATCH")}>
      {(_,f)=><div className={section}>
        {Object.entries(metrics).map(([k,label])=><Text key={k} label={label} type="number" required min={step(k)} max={source.data.max[k]} step={step(k)} {...f(k)}/>)}
        <Reason {...f("reason")}/>
      </div>}
    </Editor>
}
const limits={uploadGiB:"归档上限（GiB）",expandedGiB:"解压上限（GiB）",concurrency:"并发导入数",daily:"每日导入数",minFreeGiB:"磁盘预留（GiB）"}
function ImportPolicy({close,team}){
  const path="import-policy"+(team?"?team="+encodeURIComponent(team.id):"")
  const source=useData(path)
  const defaults=useData(team?"import-policy":null)
  const title=team?"导入策略 · "+team.name:"全局导入策略"
  if(!source.data)return <Modal title={title} close={close}><Data source={source}/></Modal>
  if(team&&!defaults.data)return <Modal title={title} close={close}><Data source={defaults}/></Modal>
  const initial={...source.data,registries:source.data.registries.join("\n")}
  function save(v){
    if(v.reset)return api(path,null,"DELETE")
    const values={enabled:v.enabled,registries:v.registries.trim().split(/[\s,]+/).filter(Boolean)}
    for(const key in limits)values[key]=Number(v[key])
    // 工作区只提交差异，避免一次修改冻结其余字段的全局继承。
    if(team)for(const key in values){
      if(JSON.stringify(values[key])===JSON.stringify(defaults.data[key]))delete values[key]
    }
    return api(path,values,"PUT")
  }
  return <Editor {...{close,title,initial,save}} confirm="保存">
    {(v,f)=><>
      {team&&<>
        <Toggle {...f("reset")}>恢复全局策略</Toggle>
        {!v.reset&&<p className={desc}>保存后，与全局策略相同的设置将随全局策略更新。</p>}
      </>}
      {!v.reset&&<>
        <Toggle {...f("enabled")}>允许导入镜像</Toggle>
        <Text label="允许的镜像仓库" hint="每行一个仓库域名" multiline={3} {...f("registries")}/>
        <div className={section}>{Object.entries(limits).map(([key,label])=>
          <Text key={key} label={label} type="number" min={key==="minFreeGiB"?0:1} max={key==="uploadGiB"?150:2147483647} required {...f(key)}/>)}</div>
      </>}
    </>}
  </Editor>
}
function Account({ row:r, close }) {
  const {operate,open}=useApp()
  const data=useData("accounts/"+r.id+"/quota",10)
  const [tab,select]=useState("limits")
  return <Modal title={r.title} width="xl" close={close}>
    <Facts entries={{账号:<CopyText text={r.id}/>,登录名:r.login,工作区:r.teams.map(t=>t.name).join("、")}}/>
    <Data source={data}>{d=><>
      <Stats entries={{"24h 请求":d.day.requests,"请求 P95":d.day.p95==null?"—":fmt(d.day.p95)+" ms", "配额拒绝":d.day.rejections,服务异常:d.day.errors}}/>
      <Tabs value={tab} onChange={select} options={{limits:"当前用量",applications:"调额申请",teams:"工作区"}}/>
      {tab==="limits"?<QuotaTable data={d}/>:tab==="applications"?<Applications rows={d.applications}/>:
        <Table rows={r.teams} columns={[["名称","name"],["标识",t=><CopyText text={t.id}/>],["创建时间",t=>date(t.created)],
          operate&&["操作",t=><Link onClick={()=>open(close=><ImportPolicy close={close} team={t}/>)}>导入策略</Link>]]}/>}
    </>}</Data>
  </Modal>
}
export function Accounts() {
  const { root,operate,open,go,params }=useApp()
  const source=useData("accounts",10)
  const [q,setQ]=useState(params.get("q")||"")
  const details=r=>open(close=><Account row={r} close={close}/>)
  const create=()=>open(close=><Editor title="新增租户" close={close} confirm="创建" message="该邮箱可使用验证码登录" save={v=>api("accounts",v)}>
    {(_,f)=><><Text label="租户名称" maxLength={48} required {...f("title")}/>
      <Text label="所有者邮箱" type="email" required maxLength={254} {...f("email")}/></>}
  </Editor>)
  function update(r,action,title) {
    open(close=><Editor title={title} close={close} danger={["disable","block","revoke"].includes(action)} confirm={title}
      save={v=>api("accounts/"+r.id,{...v,action},"PATCH")}>
      {(_,f)=><><Facts entries={{租户:r.title,登录账号:r.login}}/><Reason {...f("reason")}/></>}
    </Editor>)
  }
  return <>
    <Header title="租户与配额"><Refresh onClick={source.reload}/>
      {operate&&<Btn onClick={()=>open(close=><ImportPolicy close={close}/>)}>全局导入策略</Btn>}
      {root && <><Btn onClick={()=>open(close=><Defaults close={close}/>)}><Settings/>默认配额</Btn><Btn primary onClick={create}><Plus/>新增租户</Btn></>}
    </Header>
    <Search value={q} onChange={setQ} placeholder="搜索租户、账号或 工作区"/>
    <Data source={source}>{rows=><Table rows={rows.filter(r=>contains(q,r.title,r.id,r.login,...r.teams.flatMap(t=>[t.name,t.id])))}
      columns={[
        ["租户 / 账号",r=><><Link onClick={()=>details(r)}>{r.title}</Link><p className={desc}>{r.login}</p></>],
        ["状态",r=><Status value={!r.enabled?"disabled":r.blocked?"blocked":"enabled"}/>],
        ["工作区",r=>r.teams.length],["运行中 / 总数",r=>r.active+" / "+r.sessions],["待审批","pending"],
        ["24h 限流","rejections",r=>r.rejections],["创建时间",r=>date(r.created,true),r=>r.created],
        ["操作",r=><div className={line}><Link onClick={()=>details(r)}>配额详情</Link>
          <Menu items={[
            ["查看沙箱",()=>go("sandboxes",{q:r.id})],["查看请求",()=>go("audit",{tab:"requests",q:r.id})],
            operate && (r.blocked?["恢复新增",()=>update(r,"unblock","恢复新增")]:["限制新增",()=>update(r,"block","限制新增")]),
            root && ["撤销登录",()=>update(r,"revoke","撤销登录")],
            root && (!r.enabled?["启用账号",()=>update(r,"enable","启用账号")]:["停用账号",()=>update(r,"disable","停用账号"),"danger"]),
          ]}/></div>],
      ]}/>}</Data>
  </>
}
