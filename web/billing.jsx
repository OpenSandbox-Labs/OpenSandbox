import { Download } from "@openai/apps-sdk-ui/components/Icon"
import { api, blobSave, bytes, Btn, CopyText, Data, desc, Editor, Facts, fmt, Header, line, Link, Meter, Modal, ops,
  query, Refresh, section, Select, Stats, Status, Table, Tabs, Text, useApp, useData, useListState } from "./ui"

const kinds={running:"运行",build:"构建验证",warm:"预热",paused:"暂停保留",snapshot:"命名快照",volume:"独立卷",legacy:"历史计算"}
const money=n=>n>0&&n<1e-6?"< ¥0.000001":"¥"+fmt(n,6)
const stamp=n=>new Date(n*1000).toLocaleString(document.documentElement.lang,{timeZone:"Asia/Shanghai",hour12:false})
const dims={sid:"沙箱 ID",resource:"资源 ID",template:"模板 ID",...(ops?{account:"账号 ID",team:"工作区 ID"}:{tag:"当前实例标签"})}
const metrics=[
  ["cpu","CPU","cpuSeconds"],["memory","内存","memoryGiBSeconds"],["disk","工作盘","diskGiBSeconds"],
  ["paused","暂停保留","pausedGiBSeconds"],["snapshot","命名快照","snapshotGiBSeconds"],["volume","独立卷","volumeGiBSeconds"],
]
function Budget({budget:b}) {
  const {open,owner,me}=useApp()
  function edit(){
    open(close=><Editor title="工作区月预算" close={close} confirm="保存" initial={{amount:b?.amount??100,threshold:b?.threshold??80}}
      save={v=>api("billing/budget",{team:me.team,revision:b?.revision??0,amount:Number(v.amount),threshold:Number(v.threshold)},"PUT")}>
      {(_,f)=><>
        <Text label="月预算（元）" type="number" required min={0} max={1e9} step="any" {...f("amount")} hint="每月按北京时间重置。填 0 关闭提醒。"/>
        <Text label="提醒阈值（%）" type="number" required min={1} max={100} {...f("threshold")} hint="达到阈值后在告警中心提醒，不限制运行。"/>
      </>}
    </Editor>)
  }
  return <div className={line}>
    {b?.amount>0?<><div className="w-full max-w-sm">
      <Meter used={b.spent} total={b.amount} format={money} threshold={b.threshold/100} label="本月工作区预算"/>
    </div>{b.reached&&<Status value="warning">已达 {b.threshold}% 提醒线</Status>}</>:<span className={desc}>未设置月预算</span>}
    {owner&&<Link onClick={edit}>{b?.amount>0?"调整预算":"设置预算"}</Link>}
  </div>
}
function Summary({data:d}) {
  const {usage:u,prices:p,samples:s}=d
  return <>
    <Table rows={metrics} rowKey={r=>r[0]} columns={[
      ["资源",r=>r[1]],["用量",([key,,field])=>fmt(u[field],6)+(key==="cpu"?" 核秒":" GiB 秒")],
      ["示例单价 / 时",([key])=>money(p[key])+(key==="cpu"?" / 核":" / GiB")],
      ["试算金额",([key,,field])=>money(u[field]*p[key]/3600)],
    ]}/>
    <p className={desc}>计算与卷按配置量，暂停和快照按保留字节。网络流量未计量。示例价 {p.version}，仅作试算。</p>
    {d.from<d.coverage.storageSince&&<p className={desc}>存储计量始于 {stamp(d.coverage.storageSince)}，此前无记录。</p>}
    <h3 className="font-medium">实测峰值 · {s.count} 个样本</h3>
    <div className={line}><span>CPU {fmt(s.peakCores,3)} 核</span><span>内存 {bytes(s.peakMemoryBytes)}</span>
      <span>工作盘 {bytes(s.peakDiskBytes)}</span><span className={desc}>单实例采样，保留 7 天，不参与试算。</span></div>
  </>
}
function Details({rows}) {
  const {open}=useApp()
  const show=r=>open(close=><Modal title="计量分段" close={close}>
    <Facts entries={{工作区:r.team,账号:r.account,资源:<CopyText text={r.resource}/>,类型:kinds[r.kind],
      实例:r.sid,模板:r.template,原始开始:stamp(r.since),原始结束:r.until?stamp(r.until):"计量中",
      "区间开始（秒）":r.from,"区间结束（秒）":r.to,"区间秒数":r.seconds,
      "容量（字节）":r.cpuCount?undefined:r.bytes,规格:r.cpuCount?shape(r):undefined,
      "试算（元）":r.estimatedCny,结算请求:r.rid?<CopyText text={r.rid}/>:undefined}}/>
  </Modal>)
  const shape=r=>r.cpuCount?r.cpuCount+" 核 · "+r.memoryMB+" MiB 内存 · "+r.diskSizeMB+" MiB 工作盘":bytes(r.bytes)
  return <Table remember="cost.details" rows={rows} empty="该时段没有计量明细" columns={[
    ["资源",r=><Link onClick={()=>show(r)}>{r.resource}</Link>],["类型",r=>kinds[r.kind]],ops&&["工作区","team"],
    ["开始（北京时间）",r=>stamp(r.from),r=>r.from],["时长 / 秒",r=>fmt(r.seconds,6),r=>r.seconds],
    ["有效规格或容量",shape],["试算",r=>money(r.estimatedCny),r=>r.estimatedCny],
  ]}/>
}
function Groups({data:d,tab,filter}) {
  const rows=Object.entries(d[tab])
  // 共享卷只分摊到工作区，按实例核对时单列，避免多次挂载重复加总。
  if(tab==="instances"&&d.independent.volumeGiBSeconds)rows.push(["独立卷",d.independent])
  return <Table key={tab} remember={"cost."+tab} rows={rows} rowKey={r=>r[0]} columns={[
    [{daily:"日期（北京时间）",workspaces:"工作区",instances:"实例"}[tab],
      ([k])=>tab==="daily"||k==="独立卷"?k:<Link onClick={()=>filter(tab==="instances"?"sid":"team",k)}>{k}</Link>],
    ["CPU / 核秒",r=>fmt(r[1].cpuSeconds,6)],["内存 / GiB 秒",r=>fmt(r[1].memoryGiBSeconds,6)],
    ["存储 / GiB 秒",([,v])=>fmt(v.diskGiBSeconds+v.pausedGiBSeconds+v.snapshotGiBSeconds+v.volumeGiBSeconds,6)],
    ["试算",r=>money(r[1].estimatedCny),r=>r[1].estimatedCny],
  ]}/>
}

export function Billing(){
  const {params,open}=useApp()
  const [tab,setTab]=useListState("cost.tab","summary")
  const [range,setRange]=useListState("cost.range","86400")
  const [filters,setFilters]=useListState("cost.filters",{sid:params.get("sid")||""})
  const active=Object.entries(filters).filter(([,v])=>v)
  const source=useData("billing?"+query({...filters,range}),30)
  const filter=(k,v)=>{setFilters({...filters,[k]:v});setTab("details")}
  function choose(){
    open(close=><Editor title="筛选用量" close={close} confirm="应用" initial={filters} message={false}
      save={v=>{
        if(v.tag&&!/^[^=]+=/.test(v.tag))throw Error("标签请使用键=值格式")
        setFilters(v)
      }}>
      {(_,f)=><div className={section}>{Object.entries(dims).map(([k,label])=>
        <Text key={k} label={label} {...f(k)} hint={k==="tag"?"按键=值筛选未删除的实例":undefined}/>)}</div>}
    </Editor>)
  }
  return <>
    {ops&&<Header title="用量对账"/>}
    <div className="flex flex-wrap justify-between gap-3">
      <div className={line}>
        <Select aria-label="计量时段" value={range} onChange={setRange} options={{3600:"近 1 小时",86400:"近 24 小时",604800:"近 7 天",2592000:"近 30 天",month:"本月"}}/>
        <Btn onClick={choose}>筛选用量</Btn>
        {active.length>0&&<Link onClick={()=>setFilters({})}>清除筛选</Link>}
      </div>
      <div className={line}>
        <Btn disabled={!source.data||!!source.error} onClick={()=>blobSave("opensandbox-usage-"+Math.floor(source.data.to)+".json",JSON.stringify(source.data,null,2),"application/json")}><Download/>导出明细</Btn>
        <Refresh onClick={source.reload}/>
      </div>
    </div>
    {active.length>0&&<p className={desc+" break-all"}>{active.map(([k,v])=>dims[k]+" "+v).join(" · ")}</p>}
    <Data source={source}>{d=><>
      <Stats entries={{费用试算:money(d.usage.estimatedCny),"活跃秒数":fmt(d.usage.seconds,3),"CPU 核秒":fmt(d.usage.cpuSeconds,3),"内存 GiB 秒":fmt(d.usage.memoryGiBSeconds,3)}}/>
      {!ops&&<Budget budget={d.budget}/>}
      <Tabs value={tab} onChange={setTab} options={{summary:"资源用量",daily:"按日趋势",...(ops&&{workspaces:"按工作区"}),instances:"按实例",details:"分段明细"}}/>
      {tab==="summary"?<Summary data={d}/>:tab==="details"?<Details rows={d.details}/>:<Groups data={d} tab={tab} filter={filter}/>}
    </>}</Data>
  </>
}
