import {displayName} from "./display"
import { useEffect, useState } from "react"
import { Plus } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, useData, query, section, line, desc, contains, date, mb, bytes, fmt, pct, pairs, Status, Header, Btn, Data, Table,
  CopyText, Text, Select, Search, Editor, Modal, Facts, Link, Menu, Refresh, Reason, Toggle, Tabs, Meter, Stats, ErrorLine } from "./ui"
import { History, Incidents, Plot, Range, Trends, recent } from "./observe"

const mode={ready:"允许调度",paused:"暂停调度",draining:"排空中"}
const poolKind=p=>p.kind==="gvisor"?"gVisor 执行池":"Docker 历史记录"
const resources={active:"运行实例",cpuCount:"CPU",memoryMB:"内存",diskSizeMB:"工作盘"}
const connection=r=><Status value={!r.fresh?"offline":r.probe?.connected?"connected":"disconnected"}>{!r.fresh?"数据过期":null}</Status>
const modeView=r=><Status value={r.mode}>{mode[r.mode]}</Status>
const readiness={ready:"可接单",offline:"无在线执行进程",disconnected:"探测失败",stale:"探测过期",paused:"停调",saturated:"容量耗尽",
  probe_only:"仅探测",unavailable:"运行环境未就绪"}
const blockers={...resources,memoryPressure:"内存压力",memoryAvailable:"主机内存",runtime:"运行环境",storageFree:"主机存储"}
const execution=p=>p.execution==="probe_only"?"仅探测":p.profile?p.profile.os+" · "+p.profile.architecture:"无就绪环境"
const pressure=v=>v==null?"—":fmt(v,2)+"%"
function ExecutionInfo({profile:p}){
  if(!p)return null
  return <Facts entries={{执行后端:"gVisor · "+p.platform,地域:p.region,
    客体系统:p.os,架构:p.architecture,KVM:p.kvm?"可用":"未开放",
    嵌套容器:p.nestedDocker?"可用":"未开放",特权模式:p.privileged?"可用":"未开放"}}/>
}
const admission=r=><Status value={r.admission==="saturated"?"warning":r.admission}>{readiness[r.admission]}</Status>
const summ=(xs,key)=>xs.reduce((n,x)=>n+(x[key]||0),0)
const workerCount=r=>r.execution==="probe_only"?"—":r.readyNodes+" 可调度 · "+r.nodes.length+" 已注册"

function PoolRow({row:r,inspect}){
  return <div className="flex flex-col gap-1"><Link onClick={()=>inspect(r)}>{displayName(r)}</Link><span className={desc}>{poolKind(r)} · {r.id}</span></div>
}
function Capacity({row:r,threshold=.8}){
  const total=r.capacity||r.effectiveLimits||r.limits
  return <div className="grid sm:grid-cols-2 gap-x-8 gap-y-5">
    {Object.entries(resources).map(([key,label])=><Meter key={key} {...{label,threshold}} used={r.allocated[key]} total={total[key]}
       unit={key==="cpuCount"?"核":""} format={key.endsWith("MB")?mb:v=>fmt(v,2)}/>)}
  </div>
}

export function Operations(){
  const {go}=useApp()
  const [range,setRange]=useState("3600")
  const monitor=useData("monitor?"+query(recent(range)),10)
  const pools=useData("pools",10),alerts=useData("incidents?range=86400&status=open",10),requests=useData("applications",15)
  const reload=()=>[monitor,pools,alerts,requests].forEach(s=>s.reload())
  return <>
    <Header title="运行总览"><Range value={range} onChange={setRange}/><Refresh onClick={reload}/></Header>
    <ErrorLine error={pools.error||alerts.error||requests.error}/>
    <Data source={monitor}>{d=><>
      <Stats entries={{活跃实例:<Link onClick={()=>go("sandboxes",{state:"active"})}>{fmt(d.states.active)}</Link>,
        已暂停:fmt(d.states.paused),状态切换中:fmt(d.states.transitioning),
        异常实例:<Link danger={d.states.failed>0} onClick={()=>go("sandboxes",{state:"failed"})}>{fmt(d.states.failed)}</Link>,
        "未认领告警":<Link danger={alerts.data?.length>0} onClick={()=>go("incidents")}>{fmt(alerts.data?.length)}</Link>,
        待审批:<Link onClick={()=>go("reviews")}>{fmt(requests.data?.filter(r=>r.status==="pending").length)}</Link>}}/>
      <div className="flex items-baseline justify-between gap-2">
        <h2 className="font-semibold text-base">资源池</h2><Link onClick={()=>go("pools")}>管理资源池</Link>
      </div>
      {pools.data&&<Table rows={pools.data} size={5} columns={[
        ["名称",r=><Link onClick={()=>go("pools",{tab:"pools",q:r.id})}>{displayName(r)}</Link>],["连接",connection],
        ["准入",admission],["执行进程",workerCount],["运行实例",r=>r.allocated.active+" / "+r.capacity.active],
        ["最高分配水位",r=>r.watermark==null?"—":<Meter percentOnly used={100*r.watermark} total={100} threshold={r.threshold} format={x=>fmt(x)+"%"}/>],
        ["阈值",r=>pct(r.threshold)],
      ]}/>}
      <h2 className="font-semibold text-base">调用与资源趋势</h2>
      <Trends data={d}/>
    </>}</Data>
  </>
}

const ratios=[["cpu","CPU",16],["memory","内存",4],["disk","磁盘",4]]
const modes={auto:"自动执行",observe:"仅观察",off:"停用保护"}
const stages={normal:"正常",reclaim:"内存回收阶段",stop:"停止准入",migrate:"达到迁移条件",pause:"完整暂停阶段",emergency:"紧急",unknown:"未知"}
const reasonText=code=>({healthy:"可用内存充足",headroom:"可用余量下降",reserve:"保留区告急",insufficient_time:"检查点时间不足",
  psi:"内存压力阻塞",threshold:"迁移水位",forecast:"内存持续增长",hysteresis:"尚未降到解除水位",critical:"达到暂停水位",
  no_target:"没有可用目标",ownership:"归属已切换",stale:"节点或实例已变化",initializing:"启用策略中",
  sampling_failed:"压力采样失败",policy_unavailable:"无法读取策略",oom:"OOM",memory_high:"memory.high",memory_max:"memory.max"})[code]||code||"—"
const defaults={mode:"auto",triggerPercent:85,stopPercent:75,maxConcurrent:1,cooldownSeconds:300,pauseOnNoTarget:true}
const settings=[["triggerPercent","触发水位（%）",70,90],["stopPercent","解除水位（%）",50,89],
  ["maxConcurrent","并发迁移上限",1,16],["cooldownSeconds","冷却期（秒）",0,86400]]
function PressureForm({value:p,onChange}){
  const field=k=>({value:p[k],onChange:value=>onChange({...p,[k]:value})})
  return <div className={section}>
    <Select wide label="内存压力保护" options={modes} {...field("mode")}/>
    {p.mode!=="off"&&<>
      {settings.map(([k,label,min,max])=><Text key={k} label={label} type="number" required min={min}
        max={k==="stopPercent"?p.triggerPercent-1:max} {...field(k)}/>)}
      <div className="sm:col-span-2"><Toggle {...field("pauseOnNoTarget")}>无迁移目标时暂停空闲实例</Toggle></div>
    </>}
  </div>
}

const overcommitText=v=>ratios.map(([k,label])=>label+" "+(v?.[k]==null?"—":fmt(v[k],2)+"×")).join(" · ")
const stage=r=><Status value={!r.online?"offline":({normal:"ready",emergency:"failed",unknown:"offline"})[r.health?.memoryPressure?.stage]||"warning"}>
  {!r.online?"数据过期":stages[r.health?.memoryPressure?.stage]||stages.unknown}
</Status>
const net=v=>v<0?"−"+bytes(-v):bytes(v)
function Density({row:r}){
  const p=r.health?.memoryPressure
  const capacity=v=>[v?.cpuCount==null?"—":fmt(v.cpuCount,2)+" 核",mb(v?.memoryMB),mb(v?.diskSizeMB)].join(" / ")
  // 缺少物理页和回收样本时保留未知值，不用承诺量推算收益。
  return <>
    <h3 className="font-medium">内存压力保护</h3>
    <Facts entries={{压力阶段:stage(r),压力原因:reasonText(p?.reason),宿主机:p?.hostId||"—",采样时间:date(p?.observedAt),
      "可用 / 总内存":bytes(p?.availableBytes)+" / "+bytes(p?.totalBytes),内存使用率:pressure(p?.usedPercent),
      可分配物理内存:bytes(p?.headroomBytes),快照空间预留:bytes(r.snapshotReserveBytes),
      迁移保护生效:p?.migrating==null?"—":p.migrating?"是":"否"}}/>
    <h3 className="font-medium">资源与成本</h3>
    <Facts entries={{生效超卖比:overcommitText(r.effectiveOvercommit),
      已承诺量:capacity(r.allocated),迁入预留:capacity(r.reserved),剩余资源:capacity(r.remaining),
      预计可新增实例:fmt(r.estimatedSlots)+" · 0.25 CPU / 128 MiB / 16 MiB",
      共享节省:bytes(r.sharedBytes),"近 24 小时净回收":net(r.reclaimedBytes)}}/>
    <h3 className="font-medium">压力处置记录</h3>
    <Table rows={r.pressureEvents||[]} empty="暂无压力处置记录" columns={[
      ["时间",e=>date(e.ts,true)],["实例","sid"],["操作",e=>({migrate:"迁移",pause:"暂停",reclaim:"回收",observe:"仅观察",handoff:"转交归属",pressure:"重新采样"})[e.action]||e.action],
      ["结果",e=>stages[e.result]||({ok:"成功",success:"成功",failed:"失败",skipped:"已跳过",pending:"处理中"})[e.result]||e.result],
      ["原因",e=>reasonText(e.reason)],["目标节点","target"],["耗时",e=>e.durationMs==null?"—":fmt(e.durationMs)+" ms"],["净回收",e=>net(e.reclaimedBytes)]
    ]}/>
  </>
}

function PoolForm({row:r,close}){
  const {root,notify}=useApp()
  const accounts=useData(r&&root?"accounts":null)
  const initial={...(r?{...r,threshold:Math.round(100*r.threshold)}:{kind:"gvisor"}),pressurePolicy:r?.pressurePolicy||defaults}
  async function save(v){
    // 只读探测池不参与调度，运维角色保存水位时也不回写管理员的超卖策略。
    const {overcommit,pressurePolicy:p=defaults,...fields}=v
    // 关闭自动处置时仅更新模式，保留池中已有的阈值和冷却时间。
    const pressurePolicy=p.mode==="off"?{mode:p.mode}:{...p,...Object.fromEntries(settings.map(([k])=>[k,Number(p[k])]))}
    const policy=root&&(r?r.execution!=="probe_only":v.kind==="gvisor")
      ?{overcommit:Object.fromEntries(ratios.map(([k])=>[k,Number(overcommit?.[k]??1)])),
        pressurePolicy}:{}
    if(!r)return api("pools",{...fields,...policy})
    return api("pools/"+r.id,{name:v.name,mode:v.mode,threshold:+v.threshold/100,reason:v.reason,
      ...policy,...(root&&{accounts:v.accounts})},"PATCH")
  }
  return <Editor title={r?"资源池设置":"新增资源池"} {...{close,initial,save}} confirm={r?"保存":"创建"}
    message={false} done={out=>!r&&out.kind==="gvisor"?notify("资源池已创建，请注册执行进程"):notify(out.message||(!r?"已建立连接":"策略已更新"),out.connected===false)}>
    {(v,f,patch)=><>
      <Text required label="资源池名称" maxLength={52} {...f("name")}/>
      {v.kind==="gvisor"?<Facts entries={{执行环境:"gVisor Worker",注册池标识:r?.id}}/>:<Facts entries={{连接地址:"unix:///var/run/docker.sock",用途:"仅探测"}}/>}
      {root&&(r?r.execution!=="probe_only":v.kind==="gvisor")&&<>
        <div className="grid sm:grid-cols-3 gap-3">
          {ratios.map(([k,label,max])=><Text key={k} label={label+" 超卖比"} type="number" min={1} max={max} step="any" required
            value={v.overcommit?.[k]??1} onChange={x=>patch({overcommit:{...v.overcommit,[k]:x}})}/>)}
        </div>
        <Link onClick={()=>patch({overcommit:{cpu:2,memory:1.5,disk:1.2}})}>使用建议超卖比 · 2 / 1.5 / 1.2</Link>
        <PressureForm {...f("pressurePolicy")}/>
      </>}
      {r&&<>
        <div className={section}>
          <Select label="调度策略" {...f("mode")} options={mode}/>
          <Text label="水位告警阈值（%）" type="number" min="5" max="100" required {...f("threshold")}/>
        </div>
        {root&&<fieldset className="space-y-2"><legend className="mb-2 font-medium">允许的租户</legend>
          <p className={desc}>不选择时允许全部租户。</p><ErrorLine error={accounts.error}/>
          <div className="grid sm:grid-cols-2 gap-2 max-h-48 overflow-auto">
            {accounts.data?.map(a=><Toggle key={a.id} value={v.accounts.includes(a.id)} onChange={on=>patch({accounts:on?[...v.accounts,a.id]:v.accounts.filter(x=>x!==a.id)})}>{a.title}</Toggle>)}
          </div>
        </fieldset>}
        <Reason {...f("reason")}/>
      </>}
    </>}
  </Editor>
}

function WorkerProgress({node,close}){
  const {refresh,notify}=useApp()
  // 轮询只读取安装进度，网络错误时不重复提交安装请求。
  const [failure,setFailure]=useState("")
  const source=useData(failure?null:"workers/ssh/"+encodeURIComponent(node),3)
  useEffect(()=>{
    const result=source.data
    if(!result||result.status==="installing")return
    refresh()
    if(result.status==="failed")return setFailure(result.message||"Worker 安装失败")
    close()
    notify("Worker "+node+" 已就绪，所属资源池 "+result.pool)
  },[source.data])
  return <Modal title="安装 Ubuntu Worker" close={close} error={failure} footer={<Btn onClick={close}>{failure?"确定":"后台继续"}</Btn>}>
    <Facts entries={{执行进程:node}}/>
    {!failure&&<Data source={source}>{r=><p role="status">{r.message||"正在安装并等待 Worker 就绪，可能需要几分钟。"}</p>}</Data>}
  </Modal>
}

function WorkerForm({pools,close,done,retry}){
  const capability=useData("workers/ssh?capabilities=1")
  const options=pairs(pools.filter(p=>p.kind==="gvisor"))
  // 重试只复用目标地址和仍存在的资源池，不从安装记录恢复登录凭据。
  const initial=retry?{pool:options[retry.pool]?retry.pool:"",ip:retry.ip,port:retry.port,username:""}:{pool:"",port:22,username:"root"}
  const [password,setPassword]=useState("")
  function install(v){
    // 密码只用于本次 SSH 安装，发起请求即清空，重试时需重新输入。
    setPassword("")
    return api("workers/ssh",{ip:v.ip.trim(),port:+v.port,username:v.username.trim(),password,pool:v.pool})
  }
  // 先判断权限边界，容器部署不显示密码框。
  if(!capability.data||capability.data.hostOnly)return <Modal title="添加 Ubuntu Worker" close={close}>
    <Data source={capability}>{()=><div className="grid gap-3">
      <p>在管控宿主机执行以下命令，按提示输入受信任的 Ubuntu 24.04 x86_64 节点密码。</p>
      <code className="break-all">sudo opensandbox-release worker-add IP USER [PORT [POOL]]</code>
      <p className={desc}>省略资源池时会新建 gVisor 资源池。接入进度可在本页查看。</p>
    </div>}</Data>
  </Modal>
  return <Editor title="添加 Ubuntu Worker" {...{close,done}} initial={initial}
    save={install} message={false} confirm="安装并加入">
    {(_,f,patch,busy)=><>
      <Select label="资源池" {...f("pool")} disabled={busy} options={{"":"自动新建 gVisor 资源池",...options}}/>
      <div className={section}>
        <Text label="IP 地址" required disabled={busy} {...f("ip")}/>
        <Text label="SSH 端口" type="number" min={1} max={65535} required disabled={busy} {...f("port")}/>
        <Text label="用户名" autoComplete="off" required disabled={busy} {...f("username")}/>
        <Text label="密码" type="password" autoComplete="new-password" required disabled={busy} value={password} onChange={setPassword}/>
      </div>
      <p role="status" className={desc}>{busy?"正在安装并等待 Worker 就绪，可能需要几分钟。":"仅接入受信任的 Ubuntu 24.04 x86_64 主机。请使用 IPv4 地址和 root 或 sudo 账号。节点会获得运行所需的服务密钥。"}</p>
    </>}
  </Editor>
}

function WorkerJobs({pools,q,addWorker}){
  const jobs=useData("workers/ssh",5)
  const rows=jobs.data?.filter(r=>r.status!=="ready"&&contains(q,r.ip+":"+r.port,r.node,r.pool,pools.find(p=>p.id===r.pool)?.name))
  if(!rows?.length)return <ErrorLine error={jobs.error}/>
  return <>
    <h2 className="font-semibold text-base">Worker 接入进度</h2>
    <Table rows={rows} rowKey={r=>r.node} columns={[
      ["SSH 地址",r=>r.ip+":"+r.port],["资源池",r=>pools.find(p=>p.id===r.pool)?.name||r.pool],
      ["状态",r=><Status value={r.status}>{r.status==="failed"?"安装失败":"安装中"}</Status>],
      ["进度与原因","message"],["操作",r=>r.status==="failed"?<Link onClick={()=>addWorker(r)}>重试</Link>:"—"],
    ]}/>
  </>
}

function NodeForm({row:r,pools,close}){
  const {root}=useApp()
  return <Editor title="进程调度" {...{close}} initial={{pool:r.pool,mode:r.mode,shard:0,reservePercent:0,...r.limits}} confirm="保存"
    save={v=>api("nodes/"+r.id,{mode:v.mode,revision:r.revision,reason:v.reason,...(root&&{pool:v.pool,
      limits:Object.fromEntries([...Object.keys(resources),"shard","reservePercent"].map(k=>[k,+v[k]]))})},"PATCH")}>
    {(_,f)=><>
      <Facts entries={{执行进程:r.id,策略版本:r.revision,运行实例:r.allocated.active,运行环境:r.health?.runtime,可用内存:bytes(r.health?.memoryAvailable),可用存储:bytes(r.health?.storageFree)}}/>
      <div className={section}>
        <Select label="调度状态" {...f("mode")} options={mode}/>
        {root&&<Select label="归属资源池" {...f("pool")} options={pairs(pools.filter(p=>p.kind==="gvisor"||p.id===r.pool))}/>}
      </div>
      {root&&<div className={section}>
        <Text label="调度分片" type="number" required min={0} max={255} {...f("shard")}/>
        <Text label="容量预留（%）" type="number" required min={0} max={90} {...f("reservePercent")}/>
        {Object.entries(resources).map(([k,label])=><Text key={k} label={label+"分配上限"+(k.endsWith("MB")?"（MiB）":k==="cpuCount"?"（核）":"")}
          type="number" required min={0} step={k==="cpuCount"?.25:1} {...f(k)}/>)}
      </div>}
      <Reason {...f("reason")}/>
    </>}
  </Editor>
}

function NodeTable({rows,pools}){
  const {open,operate,go}=useApp()
  const configure=row=>open(close=><NodeForm {...{row,pools,close}}/>)
  const drain=r=>open(close=><Editor title="排空执行进程" close={close} danger confirm="停止调度并排空" disabled={v=>v.confirm!==r.id}
    save={v=>api("nodes/"+r.id+"/drain",{...v,revision:r.revision})} message={false} done={out=>open(close=><Modal title="排空结果" close={close}>
      <Facts entries={{已暂停:out.paused.join("\n")||"无",已跳过:out.skipped.join("\n")||"无",失败:out.failed.join("\n")||"无"}}/>
    </Modal>)}>
    {(_,f)=><>
      <Facts entries={{执行进程:r.id,策略版本:r.revision,运行实例:r.allocated.active}}/>
      <p>停止接收新任务并暂停空闲实例，跳过正在处理请求的实例。</p>
      <Text label={"输入执行进程 ID 确认 · "+r.id} required {...f("confirm")}/><Reason {...f("reason")}/>
    </>}
  </Editor>)
  const inspect=r=>open(close=><Modal title={r.id} {...{close}} width="lg">
    <Facts entries={{状态:modeView(r),准入:admission(r),策略版本:r.revision,资源瓶颈:r.blockedBy?.map(k=>blockers[k]).join("、")||undefined,
      缺样实例:r.missing,剩余槽位:r.remaining?.active,运行环境:r.health?.runtime,镜像:<CopyText text={r.image} code/>,主机负载:fmt(r.health?.load),
      主机可用内存:bytes(r.health?.memoryAvailable),剩余存储:bytes(r.health?.storageFree),最近心跳:date(r.heartbeat),
      实际用量:[fmt(r.actual?.cpuCount,2)+" 核",bytes(r.actual?.memoryBytes),bytes(r.actual?.diskBytes)].join(" / ")}}/>
    <Density row={r}/>
    <ExecutionInfo profile={r.health?.placement?.profile}/>
    <Facts entries={{宿主内核:r.health?.placement?.hostKernel,镜像缓存:r.health?.placement?.imageCached?bytes(r.health.imageBytes):"未就绪",
      缓存镜像数:r.health?.placement?.images?.length,运行时就绪:r.health?.placement?.runnerReady?"是":"否",可用执行槽位:r.health?.slots}}/>
    <h3 className="font-medium">资源等待占比 · 近 10 秒</h3>
    <Facts entries={{CPU:pressure(r.health?.placement?.pressurePercent10s?.cpu),
      内存:pressure(r.health?.placement?.pressurePercent10s?.memory),IO:pressure(r.health?.placement?.pressurePercent10s?.io)}}/>
    <h3 className="font-medium">已分配 / 执行进程上限</h3><Capacity row={r}/>
  </Modal>)
  return <Table fixedLast rows={rows} empty="暂无注册执行进程" columns={[
    ["执行进程",r=><div className="grid gap-1"><Link onClick={()=>inspect(r)}>{r.id}</Link>{r.sshAddress&&<span>{r.sshAddress}</span>}<span className={desc}>{pools.find(p=>p.id===r.pool)?.name}</span></div>],
    ["心跳",r=><Status value={r.online?"online":"offline"}/>],["调度状态",modeView],["准入",admission],["内存压力",stage],["预计可新增实例",r=>fmt(r.estimatedSlots)],["缺样实例","missing"],
    ["运行实例",r=>r.allocated.active+" / "+r.limits.active],["可用内存",r=>bytes(r.health?.memoryAvailable)],
    ["可用存储",r=>bytes(r.health?.storageFree)],["最近心跳",r=>date(r.heartbeat,true),r=>r.heartbeat],
    ["操作",r=><div className={line}><Link onClick={()=>go("sandboxes",{q:r.id})}>查实例</Link>
      <Link onClick={()=>go("audit",{tab:"requests",q:r.id})}>查请求</Link>
      {operate&&<Menu items={[["进程设置",()=>configure(r)],["排空执行进程",()=>drain(r),"danger"]]}/>}</div>],
  ]}/>
}

const scaleAction={expand:"扩容",consolidate:"合并负载",hold:"维持"}
const scaleStatus={pending:"等待回执",accepted:"提供方已接收",unconfirmed:"未确认"}
function Elasticity({row:r}){
  const {forecast:f,lastScaleRequest:op,settledSavings:s}=r
  const capacity=v=>[v.cpuCount==null?"—":fmt(v.cpuCount,2)+" 核",mb(v.memoryMB),mb(v.diskSizeMB)].join(" / ")
  return <>
    {f&&<><h3 className="font-medium">未来 5 分钟容量预测</h3>
      <Facts entries={{建议:scaleAction[f.action]+" · "+r.onlineNodes+" → "+f.desiredWorkers+" 个等规格进程",
        采样:f.samples+" 个历史水位",预计峰值:capacity(f.projected),当前闲置预留:capacity(f.unusedReservation)}}/></>}
    {r.execution==="local"&&<Facts entries={{最近扩缩请求:op?date(op.requestedAt)+" · "+scaleAction[op.action]+"至 "+op.desiredWorkers+" 个进程":"暂无记录",
      释放候选:op?.releaseCandidate||undefined,提供方回执:op?scaleStatus[op.status]:undefined}}/>}
    <h3 className="font-medium">相对弹性上限的累计节省</h3>
    {s?<Facts entries={{已结算运行段:s.intervals+" 段 · "+date(s.since)+" 至 "+date(s.until),
      CPU:fmt(s.cpuHours,5)+" 核时",内存:fmt(s.memoryGiBHours,5)+" GiB·时"}}/>:<p className={desc}>暂无包含弹性上限的已结算运行段</p>}
  </>
}

function PoolInfo({row:r,close}){
  const src=useData("pools/"+r.id+"/history",20)
  const probe=r.probe||{}
  return <Modal title={r.name} {...{close}} width="lg">
    <Facts entries={{资源池ID:<CopyText text={r.id} code/>,连接:connection(r),地址:r.endpoint,
      执行环境:execution(r),连接状态:probe.message||undefined,最近探测:date(r.checked),调度:modeView(r),允许租户:r.accounts.join("、")||"全部",
      准入:admission(r),缺样实例:r.missing,执行进程:r.execution==="probe_only"?undefined:r.readyNodes+" 可调度 / "+r.onlineNodes+" 在线 / "+r.nodes.length+" 已注册",
      实际消耗:r.actual?[fmt(r.actual.cpuCount,2)+" 核",bytes(r.actual.memoryBytes),bytes(r.actual.diskBytes)].join(" / "):"无采样"}}/>
    <ExecutionInfo profile={r.profile}/>
    {r.pressurePolicy&&<Facts entries={{内存压力保护:modes[r.pressurePolicy.mode],
      "触发 / 解除":pressure(r.pressurePolicy.triggerPercent)+" / "+pressure(r.pressurePolicy.stopPercent),
      并发迁移上限:r.pressurePolicy.maxConcurrent,"冷却期（秒）":r.pressurePolicy.cooldownSeconds,
      无迁移目标时暂停空闲实例:r.pressurePolicy.pauseOnNoTarget?"是":"否"}}/>}
    {r.execution!=="probe_only"&&r.overcommit&&<Facts entries={{超卖比:overcommitText(r.overcommit),
      生效超卖比:r.effectiveOvercommit&&overcommitText(r.effectiveOvercommit),
      原始容量:r.baseCapacity&&[fmt(r.baseCapacity.cpuCount,2)+" 核",mb(r.baseCapacity.memoryMB),mb(r.baseCapacity.diskSizeMB)].join(" / ")}}/>}
    <h3 className="font-medium">已分配 / 调度容量</h3><Capacity row={r} threshold={r.threshold}/>
    {r.execution!=="probe_only"&&<Elasticity row={r}/>}
    {r.execution==="probe_only"&&<><h3 className="font-medium">{poolKind(r)}</h3>
    {probe.connected?<Facts entries={{引擎版本:probe.version,存储驱动:probe.driver,在运行的容器:probe.containers,
      CPU:fmt(probe.cores,2)+" 核",内存:bytes(probe.memoryBytes),已使用CPU:probe.actualCpu!=null?fmt(probe.actualCpu,2)+" 核":undefined,
      已使用内存:probe.actualMemory!=null?bytes(probe.actualMemory):undefined,统计范围:probe.partial?"仅首批数据":undefined}}/>:<p className={desc}>无可用连接</p>}</>}
    <Data source={src}>{list=>{
      const rows=[...list].reverse().map(r=>({ts:r.ts,allocated:r.allocated.cpuCount,cpu:r.actual?.cpuCount,
        used:r.actual?.memoryBytes==null?null:r.actual.memoryBytes/1048576,memory:r.allocated.memoryMB}))
      return <div className="grid sm:grid-cols-2 gap-5">
        <Plot title="已分配 CPU" unit="核" rows={rows} name="allocated"/><Plot title="实际 CPU" unit="核" rows={rows} name="cpu" color="#008770"/>
        <Plot title="已分配内存" unit="MiB" rows={rows} name="memory"/><Plot title="实际内存" unit="MiB" rows={rows} name="used" color="#008770"/>
      </div>
    }}</Data>
  </Modal>
}
export function Pools(){
  const {open,root,operate,notify,params}=useApp()
  const [q,search]=useState(params.get("q")||""), [selected,select]=useState(params.get("tab"))
  const tab=selected==="nodes"?"nodes":"pools"
  const source=useData("pools",10)
  const pools=source.data||[]
  const inspect=row=>open(close=><PoolInfo {...{row,close}}/>)
  const configure=row=>open(close=><PoolForm {...{row,close}}/>)
  const addWorker=retry=>open(close=><WorkerForm {...{pools,close,retry}} done={({node})=>{
    search("");select("nodes")
    open(close=><WorkerProgress {...{node,close}}/>)
  }}/>)
  const remove=r=>open(close=><Editor title="移除资源池" {...{close}} danger confirm="移除"
    save={v=>api("pools/"+r.id,v,"DELETE")}>
    {(_,f)=><><p>确认移除 {r.name} 的连接配置？</p><Reason {...f("reason")}/></>}
  </Editor>)
  async function check(r){
    try{
      const result=await api("pools/"+r.id+"/check",{})
      source.reload()
      notify(result.connected?"连接正常":result.message,!result.connected)
    }catch(e){notify(e.message,true)}
  }
  const match=(r,n)=>contains(q,r.name,r.id,r.endpoint,r.kind,n?.id,n?.sshAddress)
  const rows=pools.filter(r=>match(r)||r.nodes.some(n=>match(r,n)))
  return <>
    <Header title="资源池与节点">
      <Refresh onClick={source.reload}/>
      {root&&<Btn disabled={!source.data} onClick={()=>addWorker()}><Plus/>添加 Worker</Btn>}
      {root&&tab==="pools"&&<Btn primary onClick={()=>configure()}><Plus/>新增资源池</Btn>}
    </Header>
    <Tabs value={tab} onChange={select} options={{pools:"资源池",nodes:"执行进程"}}/>
    <Stats entries={{资源池:pools.length,
      在线执行进程:summ(pools,"onlineNodes"),可调度进程:summ(pools,"readyNodes"),
      高水位:pools.filter(r=>r.watermark!=null&&r.watermark>=r.threshold).length,饱和进程:summ(pools,"saturatedNodes"),
      缺样实例:summ(pools,"missing"),连接异常:pools.filter(r=>!r.fresh||!r.probe.connected).length}}/>
    <Search value={q} onChange={search} placeholder="搜索资源池、执行进程或地址"/>
    <Data source={source}>{()=>tab==="nodes"?<>
      {root&&<WorkerJobs {...{pools,q,addWorker}}/>}
      <NodeTable rows={rows.flatMap(r=>r.nodes.filter(n=>match(r,n)))} pools={pools}/>
    </>:
      <Table rows={rows} fixedLast empty="没有匹配的资源池" columns={[
        ["资源池",r=><PoolRow row={r} inspect={inspect}/>],["连接",connection],["调度",modeView],["准入",admission],
        ["执行进程",r=>r.execution==="probe_only"?"—":<Link onClick={()=>{search(r.id);select("nodes")}}>{workerCount(r)}</Link>],
        ["最高分配水位",r=>r.watermark!=null?<div className="space-y-1"><Meter percentOnly used={r.watermark} total={1} threshold={r.threshold} format={pct}/><p className={desc}>阈值 {pct(r.threshold)}</p></div>:"—",r=>r.watermark],
        ["CPU 分配 / 实耗",r=><div className="space-y-1"><p>{fmt(r.allocated.cpuCount,2)} 核</p><p className={desc}>{fmt(r.actual?.cpuCount,2)} 核</p></div>],
        // 资源池名称下已有环境类型。完整配置收在详情，避免右侧固定操作列覆盖水位和实耗。
        ["内存分配 / 实耗",r=><div className="space-y-1"><p>{mb(r.allocated.memoryMB)}</p><p className={desc}>{bytes(r.actual?.memoryBytes)}</p></div>],
        ["操作",r=><div className="flex items-center gap-2"><Link onClick={()=>inspect(r)}>详情</Link>
          {operate&&<Menu items={[["检测连接",()=>check(r)],["资源池设置",()=>configure(r)],
            root&&r.id!=="pool-local"&&["移除",()=>remove(r),"danger"]]}/>}</div>],
      ]}/>}</Data>
  </>
}

export function Alerts(){
  const {open,operate}=useApp()
  const stack=useData("stack",15)
  const [tab,select]=useState("incidents")
  const drill=()=>open(close=><Editor title="测试告警投递" close={close} confirm="开始测试" save={()=>api("stack/test",{})}
     message="测试信号已发出，等待告警投递">
      <p>向 Prometheus 发出 35 秒测试信号。Alertmanager 将向本系统投递 OpenSandboxDeliveryTest 告警和恢复事件。</p>
  </Editor>)
  return <>
    <Header title="告警与值班">{operate&&<Btn onClick={drill}>测试告警投递</Btn>}</Header>
    <Tabs value={tab} onChange={select} options={{incidents:"告警事件",monitoring:"采集与看板"}}/>
    {tab==="incidents"?<Incidents/>:<Data source={stack}>{r=><>
      <div className={line}>
        {[["运行看板",r.grafana+"/d/opensandbox-runtime"],["租户看板",r.grafana+"/d/opensandbox-tenants"],["容量看板",r.grafana+"/d/opensandbox-capacity"],
          ["Prometheus",r.prometheus],["Alertmanager",r.alertmanager]].map(([label,href])=>
          <a className="text-info mr-4 hover:underline" key={label} href={href} target="_blank" rel="noreferrer">{label} ↗</a>)}
        <Refresh onClick={stack.reload}/>
      </div>
      <Facts entries={{Grafana:<Status value={r.grafanaReady?"up":"down"}/>}}/>
      <Table rows={r.targets} rowKey={r=>r.job} empty="未取得采集目标，请核对 Prometheus 连接。" columns={[
        ["采集任务","job"],["健康状态",r=><Status value={r.health}/>],["最近采集",r=>date(r.last)],["抓取耗时",r=>fmt(r.duration*1000)+" ms"],
      ]}/>
    </>}</Data>}
  </>
}
export const Audit=History
