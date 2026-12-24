import { useApp, useListState, bytes, contains, date, desc, fmt, line, pct, Btn, CopyText, Facts, Link, Meter, Modal, Search, Stats, Status, Table, Tabs } from "./ui"

const sourceNames={nodes:"节点列表",pods:"Pod 列表",nodeMetrics:"节点指标",podMetrics:"Pod 指标"}
const errors={forbidden:"无读取权限",timeout:"查询超时",unavailable:"暂不可用"}
const diagnosis={oom:"内存不足（OOM）",scheduling:"调度失败",image:"镜像异常",container:"容器异常"}
const pressure={MemoryPressure:"内存压力",DiskPressure:"磁盘压力",PIDPressure:"进程数压力",NetworkUnavailable:"网络异常"}
const cpu=v=>v==null?"—":v>0&&v<1?fmt(v*1000,2)+" m":fmt(v,2)+" 核"
const ratio=(r,k)=>r.usage?.[k]!=null&&r.allocatable[k]>0?r.usage[k]/r.allocatable[k]:null
function watermark(nodes,key){
  // 节点实耗包含集群的全部负载，按可分配资源加权。部分缺样时不能用已采集子集代替整个集群。
  if(!nodes?.length||nodes.some(n=>ratio(n,key)==null))return "—"
  const sum=field=>nodes.reduce((s,n)=>s+n[field][key],0)
  return pct(sum("usage")/sum("allocatable"))
}
function Usage({row,resource,format}){
  const used=row.usage?.[resource],total=(row.allocatable||row.limits)?.[resource]
  return used==null||!total?<span className={desc}>{format(used)} / {format(total)}</span>:
    <Meter used={used} total={total} format={format}/>
}
function sample(row){
  if(row.usage?.cpu==null||row.usage?.memoryBytes==null)return <span className={desc}>{row.phase==="Pending"?"等待采样":"缺样"}</span>
  return date(row.sampledAt,true)
}
function NodeStatus({node:n}){
  return <div className={line}>
    <Status value={n.ready==null?"unknown":n.ready?"ready":"offline"}>{n.ready==null?"未知":n.ready?"就绪":"未就绪"}</Status>
    {n.cordoned&&<Status value="paused">停调</Status>}
    {n.pressure.map(x=><Status key={x} value="warning">{pressure[x]}</Status>)}
  </div>
}
function PodStatus({pod:p}){
  if(p.terminating)return <Status value="draining">终止中</Status>
  if(p.diagnosis)return <Status value="warning">{diagnosis[p.diagnosis]}</Status>
  if(p.phase==="Running"&&!p.ready)return <Status value="warning">未就绪</Status>
  const label={Pending:p.node?"启动中":"待调度",Running:"运行中",Succeeded:"已完成",Failed:"失败"}
  return <Status value={p.phase?.toLowerCase()}>{label[p.phase]||"未知"}</Status>
}
const advice={
  scheduling:"检查节点可分配资源、污点与沙箱调度约束。",
  image:"检查镜像版本、拉取权限与节点到仓库的网络。",
  container:"核对启动命令、挂载配置与退出码。",
  oom:"对照内存上限排查峰值，必要时提高上限。"
}
const exitText=e=>e?"退出码 "+(e.code??"未知")+(e.oom?" · OOMKilled":""):"—"
function PodDetail({pod:p,close,node}){
  const {scheduled,reason,containers=[]}=p.details||{}
  const next=advice[p.diagnosis]||(reason==="SchedulingGated"?"检查尚未解除的调度门控。":
    containers.some(c=>c.previousExit?.oom)?"上次退出发生 OOM，检查历史内存峰值与上限。":null)
  const {go}=useApp()
  const jump=(path,extra={})=>{close();go(path,{...extra,q:p.sessionId})}
  const pair=(key,format)=>[format(p.usage?.[key]),format(p.requests[key]),format(p.limits[key])].join(" / ")
  return <Modal title="Pod 详情" close={close} width="lg" footer={p.sessionState&&<>
    <Btn onClick={()=>jump("audit",{tab:"requests"})}>查请求</Btn>
    <Btn primary onClick={()=>jump("sandboxes")}>查沙箱</Btn>
  </>}>
    <Facts entries={{Pod:<CopyText text={p.name}/>,状态:<PodStatus pod={p}/>,节点:p.node||"待调度",
      沙箱:p.sessionId?<CopyText text={p.sessionId}/>:"未标记",沙箱状态:p.sessionState?<Status value={p.sessionState}/>:"未关联",
      调度条件:[{True:"已调度",False:"未调度",Unknown:"未知"}[scheduled]||"未上报",reason].filter(Boolean).join(" · "),
      节点状态:node?[node.ready?"就绪":"未就绪",node.cordoned&&"已停调",...node.pressure.map(k=>pressure[k])].filter(Boolean).join(" · "):"—",
      沙箱代次:p.generation,Pod代次:p.podGeneration,
      "CPU 实耗 / 请求 / 上限":pair("cpu",cpu),"内存实耗 / 请求 / 上限":pair("memoryBytes",bytes),
      已观测重启:p.restarts??"未上报",创建时间:date(p.createdAt),采样时间:date(p.sampledAt)}}/>
    {next&&<p className="text-sm my-3">{next}</p>}
    {containers.length>0&&<Table rows={containers} rowKey={c=>c.name} columns={[
      ["容器",c=>(c.init?"初始化 · ":"")+c.name],
      ["状态",c=>({running:"运行中",waiting:"等待",terminated:"已退出"}[c.state]||"未知")],
      ["重启",c=>c.restarts??"—"],["本次退出",c=>exitText(c.exit)],["上次退出",c=>exitText(c.previousExit)]
    ]}/>}
  </Modal>
}

export function AckOperations({data:d}){
  const {open,go,params}=useApp()
  const [q,search]=useListState("ack.q",params.get("q")||"")
  const [scope,setScope]=useListState("ack.scope","all")
  const dedicated=scope==="gvisor"
  const pool=dedicated?d.nodes?.filter(n=>n.dedicated):d.nodes
  const names=new Set(pool?.map(n=>n.name))
  const available=pool?.filter(n=>n.ready&&!n.cordoned).length
  const pending=p=>!p.node&&p.phase==="Pending"&&!p.terminating
  // 未分配节点的 Pod 无法判定归属，切换专用池时保留，以便排查零节点下的调度失败。
  const scopedPods=d.pods?.filter(p=>!dedicated||names.has(p.node)||pending(p))
  const exact=d.nodes?.some(n=>n.name===q)
  const pods=(scopedPods||[]).filter(p=>exact?p.node===q:contains(q,p.name,p.node,p.sessionId))
  const counts=new Map()
  for(const p of d.pods||[])counts.set(p.node,(counts.get(p.node)||0)+1)
  const matches=new Set(pods.map(p=>p.node))
  const nodes=(pool||[]).filter(n=>exact?n.name===q:contains(q,n.name)||matches.has(n.name))
  const failed=Object.entries(d.sources).filter(([,v])=>v!=="ok")
  const inspect=p=>open(close=><PodDetail pod={p} node={d.nodes?.find(n=>n.name===p.node)} close={close}/>)
  return <>
    <Stats entries={{可用节点:available,不可用节点:pool?pool.length-available:null,
      缺样节点:pool?.filter(n=>n.usage?.cpu==null||n.usage?.memoryBytes==null).length,
      "节点 CPU 水位":watermark(pool,"cpu"),节点内存水位:watermark(pool,"memoryBytes"),
      "已分配 Pod":dedicated&&!pool?null:scopedPods?.filter(p=>p.node).length,待调度:d.pods?.filter(pending).length}}/>
    {failed.length>0&&<div role="status" className={line}><Status value="warning">采集不完整</Status>
      {failed.map(([key,v])=><span key={key} className={desc}>{sourceNames[key]}{errors[v]}</span>)}</div>}
    <div className="flex items-center justify-between gap-4">
      <Tabs value={scope} onChange={v=>{if(exact)search("");setScope(v)}} options={{all:"全部节点",gvisor:"沙箱专用池"}}/>
      <Search value={q} onChange={search} placeholder="搜索节点、Pod 或沙箱 ID"/>
      <span className={desc}>{d.namespace} · 更新于 {date(d.observedAt,true)}</span>
    </div>
    <h2 className="font-semibold text-base">集群节点</h2>
    <Table rows={nodes} remember="ack.nodes" rowKey={r=>r.name}
      empty={!pool?"节点列表不可用":pool.length?"没有匹配的节点":dedicated?"专用池暂无节点":"集群暂无节点"} columns={[
      ["节点",r=><div className="grid gap-1"><Link onClick={()=>search(r.name)}>{r.name}</Link>
        <span className={desc}>{r.dedicated?"沙箱专用":"其他节点"}</span></div>,r=>r.name],
      ["状态",r=><NodeStatus node={r}/>],
      ["CPU 实耗 / 可分配",r=><Usage row={r} resource="cpu" format={cpu}/>,r=>ratio(r,"cpu")],
      ["内存实耗 / 可分配",r=><Usage row={r} resource="memoryBytes" format={bytes}/>,r=>ratio(r,"memoryBytes")],
      ["沙箱 Pod",r=>d.pods?counts.get(r.name)||0:"—"],["采样时间",sample,r=>r.sampledAt]
    ]}/>
    <h2 className="font-semibold text-base">沙箱 Pod</h2>
    <Table rows={pods} remember="ack.pods" rowKey={p=>p.name} empty={d.pods?q?"没有匹配的 Pod":"暂无沙箱 Pod":"Pod 列表不可用"} columns={[
      ["Pod",p=><Link onClick={()=>inspect(p)}>{p.name}</Link>,p=>p.name],
      ["状态",p=><PodStatus pod={p}/>],
      ["沙箱",p=>p.sessionState?<Link onClick={()=>go("sandboxes",{q:p.sessionId})}>{p.sessionId}</Link>:p.sessionId||"未标记"],
      ["节点",p=>p.node?<Link onClick={()=>search(p.node)}>{p.node}</Link>:"待调度"],
      ["CPU 实耗 / 上限",p=><Usage row={p} resource="cpu" format={cpu}/>,p=>p.usage?.cpu],
      ["内存实耗 / 上限",p=><Usage row={p} resource="memoryBytes" format={bytes}/>,p=>p.usage?.memoryBytes],
      ["重启","restarts",p=>p.restarts],["采样时间",sample,p=>p.sampledAt]
    ]}/>
  </>
}
