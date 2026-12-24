import { useApp, useData, api, ops, line, desc, Btn, Modal, Data, Facts, Table, Reason, Editor, CopyText, Status, Link, date, fmt, bytes, duration, blobSave } from "./ui"

export const outcomes={success:"成功",failed:"执行失败",service_error:"服务异常",timeout:"执行超时",cancelled:"已取消",rejected:"已拒绝",
  streaming:"传输中",reader_closed:"读者断开",reader_timeout:"读取超时",revoked:"授权已撤回",lease_lost:"并发租约失效",unknown:"结果未知"}
export const result=r=><Status value={["timeout","failed","service_error","lease_lost"].includes(r.outcome)?"failed":r.outcome}>{outcomes[r.outcome]}</Status>
const phases={admission:"读取与准入",queue:"实例锁等待",startup:"启动",wake:"唤醒",execute:"客体调用",commit:"提交结果",headers:"至响应头",
  firstFrame:"至网关首帧",lastFrame:"至网关末帧",stream:"流式传输"}

export function RequestDetail({row,close,actionLabel}){
  const {open,go,operate,owner}=useApp()
  const detail=useData(ops?"requests/"+row.rid:null,row.outcome==="streaming"?3:0)
  const r=detail.data?.request||row, t=r.trace||{}, w=t.worker, s=detail.data?.session
  const uncertain=r.outcome==="unknown"||["resize_unknown","outcome_unknown"].includes(r.reason)
  // 摘要可转交客服。只复制定位字段和已知错误码，路径、调用者、客体输出及自由文本均不外发。
  const summary=JSON.stringify({rid:r.rid,ts:r.ts,status:r.status,outcome:uncertain?"unknown":r.outcome,
    ms:r.ms,reason:["team_quota","resize_unknown","outcome_unknown"].includes(r.reason)?r.reason:undefined})
  const filter=q=>go(ops?"audit":"events",{tab:"requests",q})
  const download=()=>open(done=><Editor title="导出诊断证据" close={done} confirm="导出" save={v=>api("requests/"+r.rid+"/export",v)}
    done={pack=>blobSave("opensandbox-"+r.rid+".json",JSON.stringify(pack,null,2),"application/json")} message="诊断证据已导出">
    {(_,f)=><><Facts entries={{请求:r.rid,工作区:r.team||"系统",范围:"单次请求、关联事件、操作人及资源用量"}}/><Reason {...f("reason")}/></>}
  </Editor>)
  return <Modal title="请求详情" close={close} width="lg" footer={<>
    {r.sid&&<Btn onClick={()=>go(ops?"sandboxes":"instances",{q:r.sid})}>定位实例</Btn>}
    {ops&&w?.node&&<Btn onClick={()=>go("pools",{q:w.node,tab:"nodes"})}>进程调度</Btn>}
    <Btn onClick={()=>go(ops?"audit":"events",{tab:"events",q:r.rid})}>关联事件</Btn>
    {operate&&<Btn primary onClick={download}>导出证据</Btn>}
  </>}>
    <div className={line}>{result(r)}<span>{r.route}</span><span className={desc}>HTTP {r.status} · {fmt(r.ms)} ms</span></div>
    {!ops&&<div className={line}>
      <CopyText text={summary} label="脱敏诊断摘要"/>
      {uncertain?<span role="alert">结果未知，请先查看关联事件并核对实例和任务产物，确认操作未生效前不要重复提交。</span>
        :r.reason==="team_quota"&&(owner?<Link onClick={()=>go("quota")}>查看工作区配额</Link>:<span>请联系工作区所有者核对剩余配额。</span>)}
    </div>}
    <Facts entries={{请求号:<CopyText text={r.rid} code/>,链路:t.id?<Link onClick={()=>filter(t.id)}>{t.id}</Link>:undefined,
      时间:date(r.ts),调用者:row.actor,工作区:ops&&r.team?<Link onClick={()=>filter(r.team)}>{r.team}</Link>:undefined,
      沙箱:r.sid?<CopyText code text={r.sid}/>:undefined,进程:t.pid,退出码:t.exitCode??undefined,原因:r.reason||undefined,
      请求体:bytes(t.inputBytes),响应体:bytes(t.outputBytes),
      执行进程:ops&&w?.node?<Link onClick={()=>filter(w.node)}>{w.node}</Link>:undefined,进程任期:ops?w?.instance:undefined,
      资源池:w?.pool||undefined,实例代次:w?.generation,模板:w?.template,构建:w?.build||undefined,
      当前状态:s?<Status value={s.state}/>:undefined,累计计算:s?duration(s.computeSeconds):undefined}}/>
    {t.stages&&<Table rowKey={p=>p[0]} rows={Object.entries(phases).filter(([k])=>t.stages[k]!=null)}
      columns={[["阶段",p=>p[1]],["耗时",p=>fmt(t.stages[p[0]])+" ms"]]}/>}
    {ops&&<Data source={detail}>{d=><>
      {d.events.length>0&&<Table rows={d.events} columns={[["关联事件",e=>actionLabel(e.action)],["时间",e=>date(e.ts)],["状态",e=><Status value={e.state}/>],["耗时",e=>fmt(e.ms)+" ms"]]}/>}
      {d.audit.length>0&&<Table rows={d.audit} columns={[["操作","action"],["处理人","actor"],["时间",e=>date(e.ts)]]}/>}
      {d.incidents.map(i=><Link key={i.id} onClick={()=>go("incidents",{q:i.id})}>关联告警 · {i.reason}</Link>)}
    </>}</Data>}
  </Modal>
}

const steps=[
  [/WorkerStale|runtime|outcome_unknown/,"核对执行进程任期、最近心跳和实例最后一次事件。结果未知时先检查副作用，避免重放。"],
  [/Pool|capacity|storage|Checkpoint/,"核对准入、剩余额度和存储空间。维护前停止调度，核对受影响实例后再排空。"],
  [/Queue|queue|quota/,"核对工作区并发、长连接和实例队列。先释放闲置读者，再重试被拒绝的请求。"],
  [/Collection|Exporter|SamplesMissing/,"查看采集目标、最后心跳和缺失样本。采样恢复前保留此前判断。"],
  [/delivery/i,"核对通知接收端和最近响应码，检查重试和恢复回执。"],
]
const updates={"alert.ack":"认领","alert.mute":"静默","alert.unmute":"取消静默","alert.expired":"静默到期",
  "alert.handoff":"交班","alert.escalated":"超时升级",firing:"首报",escalated:"升级通知",resolved:"恢复通知"}
export function IncidentDetail({id,close}){
  const {go}=useApp()
  const source=useData("incidents/"+id,4)
  return <Modal title="告警详情" close={close} width="lg">
    <Data source={source}>{({incident:r,changes,deliveries,deliveryEnabled})=><>
      <div className={line}><Status value={r.state}/><span className="font-medium">{r.message}</span></div>
      <Facts entries={{告警编号:<CopyText text={id}/>,原因:r.reason,工作区:r.team||"系统",沙箱:r.sid||undefined,
        处理人:r.assignee||"未认领",首次发生:date(r.first_at),最后发生:date(r.last_at),累计次数:r.hits,
        静默至:r.muted_until?date(r.muted_until):undefined,恢复时间:r.resolved_at?date(r.resolved_at):undefined,
        排障步骤:steps.find(([re])=>re.test(r.reason))?.[1]||"查看关联请求、实例事件和采集目标，确认故障范围。"}}/>
      <div className={line}>
        {r.sid&&<Btn onClick={()=>go("sandboxes",{q:r.sid})}>定位实例</Btn>}
        {(r.rid||r.sid||r.team)&&<Btn onClick={()=>go("audit",{tab:"requests",q:r.rid||r.sid||r.team})}>关联请求</Btn>}
        <Btn onClick={()=>go("pools")}>资源池与节点</Btn>
      </div>
      <Table rows={changes} empty="尚无处置记录" columns={[["处置",v=>updates[v.action]||v.action],["时间",v=>date(v.ts)],["处理人","actor"],
        ["原因或交班记录",v=><span className="block min-w-44 whitespace-normal wrap-anywhere">{v.reason||"—"}</span>]]}/>
      {deliveryEnabled&&<Table rows={deliveries} rowKey={r=>r.kind} empty="尚无投递记录" columns={[["值班通知",v=>updates[v.kind]],["尝试次数","attempts"],
        ["最近响应",v=>v.status==null?"—":v.status||"连接失败"],["投递时间",v=>v.delivered?date(v.delivered):r.resolved_at&&v.kind!=="resolved"?"已停止":"等待重试"]]}/>}
    </>}</Data>
  </Modal>
}
