import { useState } from "react"
import { Bell, Download, Plus } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, useData, useListState, ops, date, fmt, pct, duration, contains, line, section, desc, Header, Btn, Data, Link, Menu, Table, Stats,
  Search, Select, Text, Status, CopyText, Modal, Editor, Facts, Refresh, Tabs, query, blobSave, JsonBlock, useRemove, Reason, bytes } from "./ui"
import { RequestDetail, IncidentDetail, result, outcomes } from "./diagnostics"
import { Billing } from "./billing"
import { Applications, QuotaTable } from "./quotas"

const intervals={900:"近 15 分钟",1800:"近 30 分钟",3600:"近 1 小时",21600:"近 6 小时",43200:"近 12 小时",86400:"近 24 小时",604800:"近 7 天",1209600:"近 14 天"}
const actions={
  outbound_allowed:"出站放行",outbound_refused:"出站拒绝",
  scheduled:"已分配执行进程",create:"创建沙箱",start_failed:"启动失败",checkpoint_begin:"开始保存",pause:"手动暂停",lease_pause:"到期暂停",idle:"空闲暂停",
  restore_begin:"开始恢复",resume:"恢复运行",wake:"按需唤醒",connect:"重新连接",restore_failed:"恢复失败",renew:"续期",delete:"释放",delete_begin:"开始释放",
  expired:"过期回收",lease_end:"到期释放",snapshot:"快照已保存",snapshot_pause:"捕获快照",snapshot_resume:"完成捕获",code:"执行代码",code_error:"代码异常",
  command:"执行命令",command_error:"命令异常",spawn:"启动进程",signal:"发送信号",input:"终端输入",resize_pty:"调整终端尺寸",write:"写入文件",read:"读取文件",ListDir:"列出目录",Stat:"查询文件",
  MakeDir:"创建目录",Remove:"移除文件",Move:"移动文件",local_autoscale:"自动调整规格",resize_begin:"开始变配",resize:"变配完成",resize_paused:"休眠时变配",resize_failed:"变配失败",resize_refused:"拒绝变配",
  resize_recovered:"变配已恢复",resize_rollback:"变配回退",update:"调整设置",preview:"预览端口",worker_lost:"进程丢失",pod_lost:"执行 Pod 丢失",recover_live:"接管进程",recover_paused:"接管恢复点",
  outcome_unknown:"结果未知",capture_interrupted:"快照中断",transport_failed:"通信中断",recovery_failed:"接管失败",build_failed:"构建失败",
  snapshot_freeze:"保存前冻结",snapshot_thaw:"保存后解冻",light_sleep:"进入浅休眠",light_wake:"唤醒浅休眠",recover_light:"恢复浅休眠",
  lifetime_end:"达到最长寿命",volume_attach:"挂载存储卷",volume_detach:"卸载存储卷",recover_start:"恢复启动",
  periodic_begin:"开始周期任务",periodic:"周期任务完成",periodic_failed:"周期任务失败",periodic_unknown:"周期任务结果未知",
  delete_stopped:"进程已停止",prewarm_ready:"预热完成",prewarm_expired:"预热过期",prewarm_interrupted:"预热中断",prewarm_failed:"预热失败",
  snapshot_restore_failed:"快照恢复失败",mount_refused:"挂载被拒",create_cancelled:"取消创建",code_start:"开始执行代码",
  RunFile:"运行文件",Find:"查找文件",FileInfo:"查询文件信息",WatchSnapshot:"查看文件变更",Replace:"替换文件",Permissions:"调整文件权限",
  browser:"操作浏览器",desktop:"操作桌面",contexts:"查看上下文",create_context:"创建上下文",restart_context:"重启上下文",remove_context:"删除上下文",
}
// 客体失败事件按操作名追加 _error，保留事件详情里的原始标识用于排查。
const labelAction = a => actions[a] || (a?.endsWith("_error")&&actions[a.slice(0,-6)]?actions[a.slice(0,-6)]+"失败":a)
const metrics={active:"运行中实例数",cpuPercent:"CPU 使用率 (%)",memoryPercent:"内存使用率 (%)",diskPercent:"磁盘使用率 (%)",errors:"每分钟服务异常",rejections:"每分钟限流",latency:"近一分钟 P95 (ms)"}
const money = n=>"¥"+fmt(n,5)
// 规格与单价分开存储，避免初始化或编辑单价时覆盖容量。
const costs={cpuRate:0.08,memoryRate:0.02,diskRate:0.001}
export function Price() {
  const [values,set] = useState({cores:1,memory:1,disk:1,count:10,hours:2,days:30,sleep:0,...costs})
  const field = (k,label,min=0,max=100000,step="any")=><Text {...{label,min,max,step}} type="number" required value={values[k]} onChange={v=>set({...values,[k]:v})}/>
  const {cores,memory,disk,count,hours,days,sleep}=values
  const h=count*hours*days, sleeping=count*sleep*days
  const parts=[["CPU",cores*h,values.cpuRate],["内存",memory*h,values.memoryRate],["工作盘",disk*h,values.diskRate],["暂停存储",(Number(memory)+Number(disk))*sleeping,values.diskRate]]
  const valid=Object.values(values).every(x=>Number.isFinite(Number(x))&&x!==""&&Number(x)>=0)&&Number(hours)+Number(sleep)<=24&&Number(count)>0
  return <>
    <Header title="价格计算器" hint="费用估算 · 人民币"/>
    <div className="grid xl:grid-cols-2 gap-10">
      <div className="space-y-7">
        <div className={section}>
          {field("cores","CPU（核）",.25,16,.25)}{field("memory","内存（GiB）",.125,32)}
          {field("disk","工作盘（GiB）",.015625,200)}{field("count","实例数",1,100000,1)}
          {field("hours","每天运行小时",0,24)}{field("sleep","每天暂停小时",0,24)}
          {field("days","使用天数",1,366,1)}
        </div>
        <hr className="border-subtle"/>
        <h2 className="font-semibold">示例单价</h2>
        <div className={section}>{field("cpuRate","每核时")}{field("memoryRate","每 GiB 内存时")}{field("diskRate","每 GiB 存储时")}</div>
      </div>
      <div className="space-y-5">
        <p className="text-secondary">预计总费用</p>
        <p className="text-4xl font-semibold tabular-nums">{valid?money(parts.reduce((n,[,a,p])=>n+a*p,0)):"—"}</p>
        {valid?<Table rows={parts} columns={[["资源",r=>r[0]],["计量",r=>fmt(r[1],3)],["单价",r=>money(r[2])],["小计",r=>money(r[1]*r[2])]]}/>:<p role="alert">请检查输入，每天运行和暂停合计不能超过 24 小时。</p>}
        <p className={desc}>浅休眠计入运行时间。暂停期间只计算存储，按内存与工作盘规格合计估算上限。未包含独立卷和命名快照。</p>
      </div>
    </div>
  </>
}

export function Incidents() {
  const {open,operate,go,params,writable,me,root}=useApp()
  const [status,setStatus]=useListState("alerts.status")
  const [q,setQ]=useListState("alerts.q",params.get("q")||"")
  const [range,setRange]=useListState("alerts.range","86400")
  const source=useData("incidents?"+query({status,q,...recent(range)}),5)
  function ack(r,action) {
    const label={ack:"认领告警",mute:"静默告警",unmute:"取消静默",handoff:"交班"}[action]
    open(close=><Editor title={label} {...{close}} confirm={label} initial={{seconds:"900"}}
      save={v=>api("incidents/"+r.id,{action,seconds:Number(v.seconds),reason:v.reason,revision:r.revision})}>
      {(_,f)=><><p>{r.message}</p>
        {action==="mute" && <Select label="静默时长" options={{300:"5 分钟",900:"15 分钟",3600:"1 小时",86400:"24 小时"}} {...f("seconds")}/>}
        {ops&&<Reason label={action==="handoff"?"交班记录":"操作原因"} {...f("reason")}/>}</>}
    </Editor>)
  }
  const show=r=>open(close=>ops?<IncidentDetail id={r.id} close={close}/>:<Modal title="告警详情" close={close}>
    <Facts entries={{告警编号:<CopyText text={r.id}/>,当前状态:<Status value={r.state}/>,告警内容:r.message,原因:r.reason,工作区:r.team||"系统",
      沙箱:r.sid?<CopyText text={r.sid}/>:undefined,关联请求:r.rid?<CopyText text={r.rid}/>:undefined,首次发生:date(r.first_at),
      最后发生:date(r.last_at),累计次数:r.hits,处理人:r.assignee||"未认领",静默至:r.muted_until?date(r.muted_until):undefined,恢复时间:r.resolved_at?date(r.resolved_at):undefined}}/>
    <div className={line}>{r.sid&&<Btn onClick={()=>go(ops?"sandboxes":"instances",{q:r.sid})}>定位实例</Btn>}
      {(r.rid||r.sid)&&<Btn onClick={()=>go(ops?"audit":"events",{tab:"requests",q:r.rid||r.sid})}>关联请求</Btn>}</div>
  </Modal>)
  return <>
    <div className={line}>
      <Select value={status} onChange={setStatus} aria-label="告警状态" options={{"":"全部状态",open:"告警中",acknowledged:"已认领",muted:"已静默",resolved:"已恢复"}}/>
      <Range value={range} onChange={setRange}/>
      <Search placeholder="搜索实例、告警或请求 ID" value={q} onChange={setQ}/>
      <Refresh onClick={source.reload}/>
    </div>
    <Data source={source}>{rows=><Table remember="alerts" rows={rows} empty="当前没有匹配的告警" fixedLast columns={[
      ["级别",r=><Status value={r.severity}/>],["告警",r=><div className="max-w-96 min-w-52 whitespace-normal"><Link onClick={()=>show(r)}>{r.message}</Link>
        <p className={desc}>{[ops&&(r.team||"系统"),r.sid].filter(Boolean).join(" / ")}</p></div>],
      ["状态",r=><Status value={r.state}>{r.state==="open"&&r.escalated_at?"已升级":null}</Status>],["次数","hits"],["处理人",r=>r.assignee||"—"],["最近发生",r=>date(r.last_at,true),r=>r.last_at],
      ["操作",r=><div className={line}><Link onClick={()=>show(r)}>详情</Link>{!r.resolved_at&&(writable||operate)&&
        (root||!r.assignee?.startsWith("operator/")||r.assignee===me.actor)&&<Menu items={[r.state==="open" && ["认领告警",()=>ack(r,"ack")],
          operate&&r.state==="acknowledged"&&["交班",()=>ack(r,"handoff")],
          r.state==="muted"?["取消静默",()=>ack(r,"unmute")]:["静默告警",()=>ack(r,"mute")]]}/>}</div>],
    ]}/>}</Data>
  </>
}
function Rules() {
  const {open,writable}=useApp()
  const remove=useRemove()
  const source=useData("rules")
  const create=()=>open(close=><Editor title="新建告警规则" {...{close}} confirm="创建" initial={{metric:"memoryPercent",threshold:"85"}}
    save={v=>api("rules",{...v,threshold:Number(v.threshold)})}>
    {(_,f)=><><Text label="规则名称" required maxLength={48} {...f("name")}/>
      <Select label="监控指标" options={metrics} {...f("metric")}/>
      <Text label="触发阈值（大于等于）" type="number" min="0.01" step="any" max="1000000" required {...f("threshold")}/>
    </>}
  </Editor>)
  return <>
    <div className={line}>{writable&&<Btn primary onClick={create}><Plus/>新建告警规则</Btn>}<Refresh onClick={source.reload}/></div>
    <Data source={source}>{rows=><Table remember="rules" rows={rows} empty="尚未配置告警规则" columns={[
      ["规则名称","name"],["指标",r=>metrics[r.metric]],["触发条件",r=>"≥ "+fmt(r.threshold,2)],["状态",r=><Status value={r.enabled?"enabled":"disabled"}/>],
      ["创建时间",r=>date(r.createdAt)],writable&&["操作",r=><Link danger onClick={()=>remove("rules",r,"告警规则")}>删除</Link>],
    ]}/>}</Data>
  </>
}
function RuntimeLogs() {
  const {open}=useApp()
  const [templateID,setTemplate]=useListState("logs.template")
  const [sandboxID,setSandbox]=useListState("logs.sid")
  const [start,setStart]=useListState("logs.start")
  const [end,setEnd]=useListState("logs.end")
  const market=useData("market"), custom=useData("templates")
  const source=useData("runtime-logs?"+query({templateID,sandboxID:sandboxID.trim(),
    start:start&&+new Date(start)/1000,end:end&&+new Date(end)/1000}))
  // 已删除的模板仍可关闭采集，已释放的实例允许直接输入 ID 检索。
  const templates=new Map([...(market.data||[]),...(custom.data||[])].map(t=>[t.id,t.name]))
  for(const id of [...(source.data?.templates||[]),templateID])if(id&&!templates.has(id))templates.set(id,id)
  const enabled=source.data?.templates.includes(templateID)
  const action=enabled?"关闭采集":"开启采集"
  function configure() {
    open(close=><Editor title={action} close={close} confirm={action}
      save={()=>api("runtime-logs",{templateID,enabled:!enabled},"PUT")}>
      <p>模板 · {templates.get(templateID)}</p>
      <p>{enabled?"关闭后不再采集新输出，已有日志按原期限保留。":"采集工作区共享实例的命令标准输出和标准错误。仅保存 SDK 实际读取的输出，请勿在命令中打印敏感信息。"}</p>
    </Editor>)
  }
  return <>
    <div className={line}>
      <Select aria-label="日志模板" value={templateID} onChange={setTemplate}
        options={[["","全部模板"],...[...templates].map(([id,name])=>[id,name+(source.data?.templates.includes(id)?" · 采集中":"")])]} />
      <Search value={sandboxID} onChange={setSandbox} placeholder="输入完整沙箱 ID"/>
      <Text type="datetime-local" aria-label="日志开始时间" value={start} onChange={setStart}/>
      <Text type="datetime-local" aria-label="日志结束时间" value={end} onChange={setEnd}/>
      <Refresh onClick={source.reload}/>
      {templateID&&source.data&&<Btn onClick={configure}>{action}</Btn>}
    </div>
    <Data source={source}>{d=><>
      <p className={desc}>已开启 {d.templates.length} 个模板 · 保留 {d.retentionDays} 天 · 最多显示最新 100 条</p>
      <Table rows={d.logs} empty={templateID?"该时段没有匹配的命令输出":"选择模板可配置日志采集"} columns={[
        ["采集时间",r=>date(r.timestamp),r=>r.timestamp],
        ["模板",r=>templates.get(r.templateID)||r.templateID],
        ["沙箱 ID",r=><CopyText code text={r.sandboxID}/>],
        ["输出流","stream"],
        ["内容",r=><div className="min-w-52 max-w-xl whitespace-pre-wrap wrap-anywhere font-mono">{r.text}{r.truncated&&<span className={desc}>（已截断）</span>}</div>],
      ]}/>
    </>}</Data>
  </>
}
export function Monitor() {
  const {params,owner}=useApp()
  const [tab,select]=useListState("tab",params.get("tab")||"monitor")
  const [sid,pick]=useListState("sid",params.get("sid")||"")
  const [range,setRange]=useListState("range","3600")
  const [template,setTemplate]=useListState("template",params.get("template")||"")
  const instances=useData("sandboxes",15)
  const rows=instances.data||[]
  const templates=new Map(rows.map(r=>[r.templateID,r.templateName||r.templateID]))
  if(template&&!templates.has(template))templates.set(template,template)
  const data=useData(tab==="monitor"?"monitor?"+query({sid,template,...recent(range)}):null,6)
  const choices=rows.filter(r=>!template||r.templateID===template).map(r=>[r.sandboxID,r.metadata.name||r.sandboxID])
  if(sid&&!choices.some(([id])=>id===sid))choices.push([sid,sid])
  return <>
    <Header title="监控告警"/>
    <Tabs value={tab} onChange={select} options={{monitor:"监控指标",rules:"告警规则",alerts:"告警历史",...(owner&&{logs:"运行日志"})}}/>
    {tab==="logs"&&owner?<RuntimeLogs/>:tab==="rules"?<Rules/>:tab==="alerts"?<Incidents/>:<>
      <div className={line}>
        <Select aria-label="选择模板" value={template} onChange={value=>{setTemplate(value);pick("")}} options={[["","全部模板"],...templates]}/>
        <Select aria-label="选择沙箱" value={sid} onChange={pick} options={[["","全部沙箱"],...choices]}/>
        <Range value={range} onChange={setRange}/><Refresh onClick={data.reload}/>
      </div>
      {(template||sid)&&<p className={desc}>只统计已关联所选实例的请求，创建前被拒绝的请求无法归属。</p>}
      <Data source={data}>{d=><Trends data={d}/>}</Data>
    </>}
  </>
}
export function LogTable({ tab, rows, compact=false }) {
  const {open,go}=useApp()
  function occurredAt(r,short=compact) {
    // 一次暂停会连续写入多条事件。详情表省略年份，仍保留毫秒以区分同一秒的先后。
    const ts=r.ts||r.created
    if(!ts)return "—"
    const display=short?date(ts).slice(5):date(ts)
    return tab==="events"?display+"."+String(Math.floor(ts*1000)%1000).padStart(3,"0"):display
  }
  function detail(r) {
    if(tab==="requests")return open(close=><RequestDetail row={r} close={close} actionLabel={labelAction}/>)
    const title={events:"事件详情",requests:"请求详情",audit:"审计记录",commands:"操作详情"}[tab]
    open(close=><Modal title={title} close={close} width="lg">
      <Facts entries={{时间:occurredAt(r,false),事件:r.action?labelAction(r.action):undefined,关联请求:<CopyText text={r.rid} code/>,沙箱:r.sid?<CopyText text={r.sid}/>:undefined,
        详情:r.detail||r.reason||undefined,处理状态:r.status&&<Status value={r.status}/>}}/>
      <JsonBlock value={r}/>
      <div className={line}>
        {r.sid&&<Btn onClick={()=>go(ops?"sandboxes":"instances",{q:r.sid})}>定位实例</Btn>}
        {r.rid&&<Btn onClick={()=>go(ops?"audit":"events",{tab:tab==="requests"?"events":"requests",q:r.rid})}>
          {tab==="requests"?"关联事件":"关联请求"}</Btn>}
      </div>
    </Modal>)
  }
  const main=tab==="events"?[
    ["事件类型",r=><Link onClick={()=>detail(r)}>{labelAction(r.action)}</Link>],
    ["类别",r=><Status value={r.category}>{r.category==="normal"?"正常":"异常"}</Status>],
    ["实例状态",r=><Status value={["light_sleep","recover_light"].includes(r.action)?"light":r.state}/>], !compact&&["模板",r=>r.template||"—"],
  ]:tab==="requests"?[
    ["请求",r=><Link onClick={()=>detail(r)}>{r.route}</Link>],
    ["响应",r=><Status value={r.status>=500?"failed":r.status>=400?"warning":"ready"}>{r.status}</Status>],
    ["结果",result],["原因",r=>r.reason||"—"],!compact&&["调用者",r=><CopyText text={r.actor} code/>],
  ]:[
    ["操作",r=><Link onClick={()=>detail(r)}>{labelAction(r.action)}</Link>],
    ["操作人","actor"],
    tab==="audit"?["对象",r=><span className="block max-w-52 truncate" title={r.target}>{r.target||"—"}</span>]:["状态",r=><Status value={r.status}/>],
    ["详情",r=><span className="block truncate max-w-64" title={r.detail||r.reason}>{r.detail||r.reason||"—"}</span>],
  ]
  return <Table remember={!compact&&tab} rows={rows} size={compact?6:15} empty="该时段没有匹配的记录" columns={[
    ["发生时间",occurredAt,r=>r.ts||r.created],
    ...main,ops&&!compact&&tab!=="commands"&&["工作区",r=>r.team||"系统"],
    !compact&&tab!=="audit"&&["沙箱 ID",r=><CopyText code text={r.sid}/>],
    ["events","requests"].includes(tab)&&["耗时",r=>r.ms==null?"未计时":r.ms+" ms",r=>r.ms],
    ["请求 ID",r=><CopyText code text={r.rid} label={r.rid?.length>12?r.rid.slice(0,9)+"…":r.rid}/>],
  ]}/>
}
export function History() {
  const {params,owner}=useApp()
  const [tab,select]=useListState("tab",params.get("tab")||"events")
  const [queryText,setQ]=useListState("queryText",params.get("q")||"")
  const [category,setCategory]=useListState("category")
  const [outcome,setOutcome]=useListState("outcome")
  const [action,setAction]=useListState("action")
  const [template,setTemplate]=useListState("template")
  const [range,setRange]=useListState("range","21600")
  const [start,setStart]=useListState("start")
  const [end,setEnd]=useListState("end")
  const market=useData(!ops && tab==="events"?"market":null)
  const custom=useData(!ops && tab==="events"?"templates":null)
  const bounds=range==="custom"?{start:start&&+new Date(start)/1000,end:end&&+new Date(end)/1000}:recent(range)
  const source=useData(tab+"?"+query({q:queryText.trim(),...bounds,...(tab==="events"&&{template,action,category}),...(tab==="requests"&&{status:outcome}),limit:1000}),12)
  const pages={events:"生命周期事件",requests:"请求记录",...((ops||owner)&&{audit:"操作审计"}),...(ops&&{commands:"控制命令"})}
  return <>
    <Header title={ops?"事件与审计":"事件中心"}>
      {!ops&&<Btn disabled={!source.data?.length} onClick={()=>blobSave(tab+".json",JSON.stringify(source.data,null,2),"application/json")}><Download/>导出</Btn>}
      <Refresh onClick={source.reload}/>
    </Header>
    <Tabs value={tab} onChange={select} options={pages}/>
    <div className={line}>
      {tab==="events"&&<>
        {!ops&&<Select aria-label="沙箱模板" options={[["","全部沙箱模板"],...[...(market.data||[]),...(custom.data||[])].map(t=>[t.id,t.name])]} value={template} onChange={setTemplate}/>}
        <Select aria-label="事件类型" value={action} onChange={setAction} options={{"":"全部事件类型",...actions}}/>
        <Select aria-label="事件类别" value={category} onChange={setCategory} options={{"":"全部类别",normal:"正常事件",error:"异常事件"}}/>
      </>}
      {tab!=="commands"&&<Select aria-label="时间范围" options={{...intervals,custom:"自定义时间"}} value={range} onChange={setRange}/>}
      {tab==="requests"&&<Select aria-label="执行结果" options={{"":"全部结果",...outcomes}} value={outcome} onChange={setOutcome}/>}
      <Search value={queryText} onChange={setQ} placeholder={tab==="audit"?"搜索对象、操作或请求 ID":tab==="requests"&&ops?"请求、链路、实例、执行进程或工作区":"搜索沙箱或请求 ID"}/>
    </div>
    {range==="custom"&&tab!=="commands"&&<div className={line}>
      <Text type="datetime-local" label="开始时间" value={start} onChange={setStart}/>
      <Text type="datetime-local" label="结束时间" value={end} onChange={setEnd}/>
    </div>}
    <Data source={source}>{rows=><>
      <LogTable tab={tab} rows={rows}/>
      {rows.length>=(tab==="commands"?300:1000)&&<p className={desc}>已显示最新 {rows.length} 条，请缩小搜索范围。</p>}
    </>}</Data>
  </>
}
export function Range({ value, onChange }) {
  return <Select aria-label="时间范围" options={intervals} value={value} onChange={onChange}/>
}
export function recent(seconds) {
  // 相对时间由服务端时钟计算，轮询和手工刷新都能移动时间窗。
  return {range: Number(seconds)}
}

export function Plot({ title, rows, name, unit="", from, to, step=15, format = fmt, color="#2473e7" }) {
  const [hover, setHover] = useState()
  const points=rows.filter(r=>r[name]!=null && Number.isFinite(+r[name]))
  const start=from||points[0]?.ts||0, end=to||points.at(-1)?.ts||1
  const max=Math.max(...points.map(p=>p[name]),.01)
  const x=r=>Math.max(0,(r.ts-start)/Math.max(1,end-start))*600
  const y=r=>131-r[name]/max*115
  const selected=(hover==null?null:points.reduce((best,p)=>!best||Math.abs(x(p)-hover)<Math.abs(x(best)-hover)?p:best,null)) || points.at(-1)
  return <section className="min-w-0 space-y-2">
    <div className="flex items-center justify-between gap-2"><h3 className="font-medium">{title}</h3>
      {selected&&<span className="tabular-nums">{format(selected[name],2)} {unit}</span>}</div>
    {selected?<div className="min-w-0">
      <div className={"flex justify-between "+desc}><span>{format(max,2)}</span><span>{date(selected.ts,true)}</span></div>
      <svg className="block w-full h-36" viewBox="0 0 600 140" role="img" aria-label={title+" 趋势"} preserveAspectRatio="none"
        onMouseLeave={()=>setHover(null)} onMouseMove={e=>{const r=e.currentTarget.getBoundingClientRect();setHover(600*(e.clientX-r.x)/r.width)}}>
        {[16,73,131].map(h=><line x1={0} y1={h} x2={600} y2={h} key={h} stroke="currentColor" strokeOpacity=".10" strokeDasharray={h===131?"0":"3 5"}/>)}
        <path d={points.map((p,i)=>((i===0||p.ts-points[i-1].ts>1.55*step)?"M":"L")+x(p)+" "+y(p)).join(" ")}
          stroke={color} strokeWidth="1.8" fill="none" strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke"/>
        {points.map((p,i)=>points.length>100&&p!==selected?null:<circle key={p.ts+"-"+i} cx={Math.max(4,Math.min(596,x(p)))} cy={y(p)} r={p===selected?4:2} fill={color}/>)}
        {hover!=null&&<line stroke={color} strokeOpacity=".4" x1={x(selected)} x2={x(selected)} y1="6" y2="135"/>}
      </svg>
      <div className={"flex justify-between "+desc}><span>{date(start,true)}</span><span>{date(end,true)}</span></div>
    </div>:<div className="h-44 grid place-items-center text-xs text-secondary border-b border-subtle">当前时段无采样</div>}
  </section>
}

export function Trends({ data, compact = false }) {
  const {totals:t, samples, requests, actions,states:s,utilization}=data
  const percent=v=>v==null?"—":fmt(v,2)+"%"
  const resources=[["CPU",utilization.cpu],["内存",utilization.memory],["工作盘",utilization.disk]]
  const view = {from:data.from,to:data.to,step:data.step}
  return <div className="space-y-6">
    {!compact&&<>
      <Stats entries={{当前沙箱:s.total,运行中:s.running,已暂停:s.paused,异常:s.failed,已释放:s.deleted}}/>
      <Stats entries={{请求成功率:t.requests?pct(t.success/t.requests):"—",创建请求:t.creates,创建成功率:t.creates?pct(t.created/t.creates):"—",
        "创建 P95":t.createP95==null?"—":fmt(t.createP95)+" ms","成功创建请求 / 秒":fmt(t.created/(data.to-data.from),4)}}/>
      <Table rows={resources} rowKey={r=>r[0]} columns={[["资源利用率",r=>r[0]],["采样平均值",r=>percent(r[1][0])],["采样峰值",r=>percent(r[1][1])]]}/>
    </>}
    {!compact && <Stats entries={{请求量:fmt(t.requests),"P95":t.p95==null?"暂无采样":fmt(t.p95)+" ms",限流:fmt(t.rejected),"5xx":fmt(t.errors),
      执行失败:fmt(t.failed),执行超时:fmt(t.timeouts),已取消:fmt(t.cancelled),读者断开:fmt(t.disconnected),读取超时:fmt(t.readerTimeouts)}}/>}
    {!compact&&<div className={line}><span className={desc}>请求体 {bytes(t.inputBytes)}</span><span className={desc}>响应体 {bytes(t.outputBytes)}</span></div>}
    {samples.some((p,i)=>p.ts-(i?samples[i-1].ts:view.from)>1.55*view.step)&&<p className={desc}>资源曲线空白的时段没有采样。</p>}
    <div className="grid md:grid-cols-2 gap-x-10 gap-y-7">
      <Plot {...view} title="请求速率" unit="次 / 秒" rows={requests} name="qps"/>
      <Plot {...view} title="占用计算资源的实例" unit="个" rows={samples} name="active" color="#008770"/>
      {!compact && <>
        <Plot {...view} title="请求成功率" unit="%" rows={requests} name="successPercent" color="#008770"/>
        <Plot {...view} title="请求量" unit="次" rows={requests} name="count"/>
        <Plot {...view} title="CPU 使用量" unit="核" rows={samples} name="cpu"/>
        <Plot {...view} title="内存使用量" unit="MiB" rows={samples} name="memory" color="#008770"/>
        <Plot {...view} title="工作盘用量" unit="MiB" rows={samples} name="disk"/>
        <Plot {...view} title="请求 P95" unit="ms" rows={requests} name="p95" color="#9361d2"/>
      </>}
    </div>
    {!compact && <>
      <Table rows={data.statuses} rowKey={r=>r.status} columns={[["HTTP 状态码","status"],["请求量","count"],["请求 P95",r=>fmt(r.p95)+" ms"]]}/>
      <h2 className="text-base font-semibold">操作耗时</h2>
      <Table rows={actions} rowKey={r=>r.action} columns={[["操作",r=>labelAction(r.action)],["次数","count",r=>r.count],["P50",r=>fmt(r.p50)+" ms"],["P95",r=>fmt(r.p95)+" ms",r=>r.p95]]}/></>}
  </div>
}

export function Overview() {
  const {params,go,route,owner}=useApp()
  const isQuota=route==="quota"
  const [tab,setTab]=useListState("tab",params.get("tab")||(isQuota?"quota":"overview"))
  const [range,setRange]=useListState("range","21600")
  const source=useData(tab==="overview"?"monitor?"+query(recent(range)):null,10)
  const quota=useData(tab==="quota"?"quota":null,5)
  const apps=useData(["quota","applications"].includes(tab)?"applications":null,6)
  return <>
    <Header title={isQuota?"配额管理":"概览"}>{tab==="overview"&&<Range value={range} onChange={setRange}/>}
      {tab!=="cost"&&<Refresh onClick={()=>{source.reload();quota.reload();apps.reload()}}/>}</Header>
    <Tabs value={tab} onChange={setTab} options={isQuota?{quota:"配额用量",applications:"申请记录"}:{overview:"总览",cost:"成本中心"}}/>
    {tab==="quota"?<Data source={quota}>{data=><QuotaTable data={data} pending={apps.data} allow/>}</Data>:
      tab==="applications"?<Data source={apps}>{rows=><Applications rows={rows}/>}</Data>:
      tab==="cost"?<Billing/>:<Data source={source}>{d=><>
        <Stats entries={{沙箱总数:d.states.total,占用计算资源:d.states.active,已暂停:d.states.paused,异常:d.states.failed,请求量:d.totals.requests}}/>
        <Trends data={d} compact/>
        <div className="flex flex-wrap gap-5"><Link onClick={()=>go("instances")}>查看沙箱实例</Link><Link onClick={()=>go("monitor")}>查看详细监控</Link>{owner&&<Link onClick={()=>go("quota")}>查看配额</Link>}</div>
      </>}</Data>}
  </>
}
