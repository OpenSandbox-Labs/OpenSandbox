import { useState } from "react"
import { api, useApp, useData, ops, date, duration, desc, line, query, Btn, Link, Refresh, Table,
  Modal, Data, Status, CopyText, Editor, Tabs, Facts, Text, blobSave } from "./ui"

const stages = [
  ["access","授权与上传","关闭自动恢复和预览，撤销临时授权，清除未提交的上传。"],
  ["runtime","进程与内存","断开终端，终止后台命令和客体进程，核实退出后停止计算计量。"],
  ["workspace","工作盘与检查点","卸载命名卷，按释放设置保留或删除私有工作盘，清除实例目录和检查点。"],
  ["cache","临时缓存","清除文件变更游标和浏览器控制、分享与布局记录。"],
  ["metadata","会话配置","清除变量、标签、挂载和启动命令，保留 24 小时的幂等关联记录。"],
]
const causes = {delete:"主动释放",expired:"保留期结束",lease_end:"租期结束",lifetime_end:"达到最长寿命",
  create_cancelled:"取消创建",prewarm_expired:"预热到期",prewarm_discard:"回收预热"}
const failures = {runtime:"进程退出未确认",workspace:"工作盘卸载或目录清理未完成",cache:"临时缓存清理未确认",metadata:"会话配置清理未确认"}
function Progress({ row }) {
  return row.completedAt ? <Status value="success">清理完成</Status> : row.fault ?
    <Status value="failed">待重试</Status> : <Status value="pending">清理中</Status>
}
function Boundaries() {
  return <Facts entries={{
    访问权限:"执行权限允许读取会话中的文件、输出和注入变量。独享会话仅创建者可操作。运维控制台只展示元数据，部署管理员仍可接触节点存储和备份。",
    命令与文件:"进程可读取工作盘、终端和后台命令的明文数据。释放会终止进程并清除会话检查点。已有卷及选择保留的工作盘仍可访问。",
    凭据:"注入变量以 AES-256-GCM 加密保存，客体进程能读取明文。释放只清除本实例配置，工作区密文和长期密钥仍需单独管理。",
    自动恢复:"完整暂停用 AES-256-GCM 加密保存工作盘和进程，包含敏感变量和登录态。开启自动恢复后，授权的工具调用可唤醒实例。只盘暂停丢弃内存并要求手动恢复。",
    浏览器:"登录资料保存在客体临时目录，关闭浏览器时清理。授权观察员可查看分享画面。操作记录和布局回放最长 15 分钟，布局限原登录会话查看，缓存在 Redis 中，不单独加密。",
    文件与交付:"短链和分段上传最长 15 分钟。上传内容与已导出交付物在数据库中不单独加密。交付物单独删除或到期，最长保留 24 小时。",
    快照与卷:"命名快照加密保存，可独立恢复，单次保留最长 30 天。快照只引用卷。卷按挂载权限读取，节点回写副本不单独加密。卷和外部对象需要另行删除。",
    备份与副本:"备份、用户下载和外部系统副本的访问、加密和期限由各自持有者管理。回执只记录本服务的逻辑清理，无法证明备份到期或物理覆写。",
    审计与计量:"请求与采样保留 7 天，事件 14 天，审计与已完成回执 90 天。计量账目独立保留。回执只记录标识、资源数量、时间和清理结果。"
  }}/>
}
function Steps({ scope, receipt:r }) {
  // 当前阶段尚未完成。只有下一阶段已经提交，才能把前一步标记为完成。
  const index = r?.completedAt ? stages.length : stages.findIndex(([key])=>key===r?.phase)
  return <>
    <div className="border-t border-subtle">
      {stages.map(([key,label,detail],i)=><div key={key} className="flex items-center gap-4 border-b border-subtle py-2.5">
        <span className="w-28 shrink-0 font-medium">{label}</span>
        <p className={desc+" grow"}>{key==="cache"&&!scope.browser?"清除文件变更游标。":detail}</p>
        {r&&<div className="shrink-0">{i<index?<Status value="success">已完成</Status>:
          i===index?<Progress row={r}/>:<span className={desc}>待处理</span>}</div>}
      </div>)}
    </div>
    <Facts entries={{
      [r?"提交时待清理":"随实例清理"]:"文件短链 "+scope.links+" · 端口分享 "+(scope.ports??0)+" · 分段上传 "+scope.uploads+" · 调试密钥 "+scope.debugKeys+" · S3 授权 "+scope.s3,
        [r?"提交时单独保留":"单独保留"]:"快照 "+scope.snapshots+" · 卷挂载 "+scope.volumes+" · 交付物 "+scope.deliveries,
      其他副本:"备份、下载副本与外部对象需另行处理。审计及计量记录保留。"
    }}/>
  </>
}
function Plan({ plan:p }) {
  return <>
    <div className={line}><Status value={p.state}/><CopyText text={p.sandboxID} code/>{p.hasEnvironment&&<span className={desc}>含注入变量</span>}</div>
    <div className="grid grid-cols-2 gap-3">
      <Facts entries={{
        到期处理:p.autoPause?"自动暂停":"释放实例",
        运行到期:p.leaseUntil?date(p.leaseUntil):undefined,
        暂停后保留:duration(p.retentionSeconds)
      }}/>
      <Facts entries={{
        自动恢复:p.autoResume?"开启":"关闭",
        保留至:p.expiresAt?date(p.expiresAt):undefined,
        强制释放:p.releaseAt?date(p.releaseAt):"未设上限"
      }}/>
    </div>
    <Steps scope={p.scope}/>
  </>
}
function Receipt({ row:r }) {
  const {open,operate}=useApp()
  // 复用带版本检查和审计的运维对账操作。工单号来自服务端，避免把敏感文件名写进审计原因。
  const retry=()=>open(close=><Editor title="重试清理" confirm="继续清理" close={close} message="已完成清理"
    save={()=>api("sandboxes/"+r.sandboxID+"/actions",{action:"reconcile",revision:r.revision,reason:"重试清理 "+r.id})}>
    <Facts entries={{工单:r.id,实例:r.sandboxID,未清项:failures[r.fault]}}/>
  </Editor>)
  return <>
    <div className={line}>
      <Progress row={r}/><CopyText text={r.id} code/>
      <div className="grow"/>
      {ops&&operate&&r.fault&&r.revision!=null&&<Btn primary onClick={retry}>重试未清项</Btn>}
      <Btn onClick={()=>blobSave(r.id+".json",JSON.stringify(r,null,2),"application/json")}>导出回执</Btn>
    </div>
    <div className="grid grid-cols-2 gap-5">
      <Facts entries={{实例:<CopyText text={r.sandboxID} code/>,工作区:ops?r.team:undefined,请求:<CopyText text={r.requestID} code/>,
        触发:causes[r.cause]||"系统回收",清理次数:r.attempts}}/>
      <Facts entries={{应释放于:date(r.dueAt),开始:date(r.startedAt),完成:r.completedAt?date(r.completedAt):"未完成",
        计划重试:r.retryAt?date(r.retryAt):undefined,回执保留至:r.expiresAt?date(r.expiresAt):undefined}}/>
    </div>
    {r.fault&&<p role="alert" className="text-danger">{failures[r.fault]}</p>}
    <Steps scope={r.scope} receipt={r}/>
  </>
}
export function Governance({ close, sid="" }) {
  const [view,setView]=useState("records")
  const [value,setValue]=useState(sid)
  const [id,find]=useState(sid)
  const path=id?"governance?"+query(id.startsWith("erase-")?{ticket:id}:{sid:id}):"governance"
  const source=useData(view==="records"?path:null,5)
  function select(v){setValue(v);find(v)}
  return <Modal title="数据治理" width="lg" close={close}>
    <Tabs value={view} onChange={setView} options={{records:"删除计划与回执",policy:"数据边界"}}/>
    {view==="policy"?<Boundaries/>:<>
      <form className={line} onSubmit={e=>{e.preventDefault();find(value.trim());source.reload()}}>
        <div className="grow"><Text placeholder="实例 ID 或工单号" aria-label="实例 ID 或工单号" value={value} onChange={setValue}/></div>
        <Btn type="submit">查询</Btn>{id&&<Btn onClick={()=>select("")}>全部回执</Btn>}
        <Refresh onClick={source.reload}/>
      </form>
      <Data source={source.error?{error:source.error}:source}>{({plan,receipts})=>plan?<Plan plan={plan}/>:id?<Receipt row={receipts[0]}/>:<>
        <Table rows={receipts} empty="暂无删除回执" columns={[
          ["工单 / 实例",r=><><Link onClick={()=>select(r.id)}>{r.id}</Link><p className={desc}>{r.sandboxID}</p></>],
          ops&&["工作区","team"],["状态",r=><Progress row={r}/>],
          ["开始",r=>date(r.startedAt,true)],
          ["结果",r=>r.fault?<span className="text-danger">{failures[r.fault]}</span>:r.completedAt?date(r.completedAt,true):"等待确认"],
        ]}/>
        {receipts.length===200&&<p className={desc}>显示最近 200 条，未完成的工单优先。按实例 ID 或工单号可查更早记录。</p>}
      </>}</Data>
    </>}
  </Modal>
}
