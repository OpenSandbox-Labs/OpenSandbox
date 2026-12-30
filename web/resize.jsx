import { useData, Text, desc, date, fmt, now, ErrorLine } from "./ui"

const resources=[
  ["cpuCount","CPU","核",.25,16,.25,"cores"],
  ["memoryMB","内存","MiB",128,32768,1,"memoryBytes"],
  ["diskSizeMB","工作盘","MiB",16,204800,1,"diskBytes"],
]
const outcomes={applied:"已生效",deferred:"暂停时调整",refused:"未调整",rolling_back:"回滚中",rolled_back:"已回滚",resizing:"调整中",recovered:"核对后生效"}

function Price({row,values}){
  const rates=row.hourlyRates
  if(!rates||resources.some(([key])=>!(+values[key]>0)))return null
  // 和费用明细使用同一版每核、每 GiB 单价。卷独立计费，不计入实例规格差额。
  const perHour=s=>s.cpuCount*rates.cpu+(s.memoryMB*rates.memory+s.diskSizeMB*rates.disk)/1024
  const hourly=perHour(values),delta=hourly-perHour(row)
  return <div className="flex flex-wrap items-baseline gap-x-2" aria-live="polite">
    <span>{row.state==="paused"?"恢复后试算":"实例试算"}</span>
    <span className="font-medium tabular-nums">¥{fmt(hourly,6)} / 小时</span>
    {delta!==0&&<span className={desc}>每小时{delta>0?"增加":"减少"} ¥{fmt(Math.abs(delta),6)}</span>}
  </div>
}

function Recent({change:r}){
  if(!r)return null
  const changes=resources.filter(([key])=>r.before[key]!==r.target[key])
    .map(([key,title,unit])=>title+" "+r.before[key]+" → "+r.target[key]+" "+unit)
  return <div className="grid gap-1">
    <div className="flex flex-wrap items-baseline gap-x-2">
      <span>最近调整 · {outcomes[r.outcome]||"结果待确认"}</span>
      <span className={desc}>{date(r.startedAt,true)}{r.durationMs!=null&&!["resizing","rolling_back"].includes(r.outcome)&&" · 耗时 "+r.durationMs+" ms"}{r.pauseWindowMs!=null&&" · 停顿 ≤ "+r.pauseWindowMs+" ms"}</span>
    </div>
    <span className={desc}>{changes.join("，")}</span>
    {r.reason&&<span className="text-danger text-xs">{r.reason}</span>}
  </div>
}

// 小于展示精度的用量依然占用资源；只有实际测得零才显示 0。
function measured(value,places=2){
  const step=10**-places
  return value>0&&value<step?"< "+step:fmt(value,places)
}

export function ResourceUse({row,values,fields,loading}){
  const paused=row.state==="paused"
  const usage=paused?row.captured:row.actual
  const sampled=usage?.cpuSampledAt
  const labels=[paused?"暂停前用量":"当前用量","可缩下界","实际生效"]
  const target=values||row.desired||row
  // 已有工作卷独立调整容量，实例变配只展示可调的计算资源。
  const named=row.volumeMounts?.some(m=>m.path==="/home/user")
  return <div className="grid gap-3">
    <div className="tabular-nums">
      <div className={"hidden sm:grid grid-cols-5 gap-2 pb-2 "+desc}>
        {["资源",...labels,paused?"恢复规格":"期望规格"].map(title=><span key={title}>{title}</span>)}
      </div>
      {resources.map(([key,title,unit,minimum,max,step,metric])=>{
        if(named&&key==="diskSizeMB")return null
        const used=usage?.[metric]
        // 下界只限制缩容。已接近上限的实例可以维持原量，仍可独立调整其他资源。
        const floor=row.minimum?.[key]
        const min=Math.min(row[key],floor??minimum)
        // CPU 用量依赖两次相邻采样，暂停前的检查点只包含内存和工作盘读数。
        const cpu=metric==="cores"
        const pending=loading?"读取中":"暂无数据"
        const missing=loading?pending:cpu&&paused?"未采集":cpu&&row.state==="running"&&now()-row.changed<16?"采样中":"暂无采样"
        const data=[used==null?missing:measured(used/(cpu?1:1048576),cpu?3:2),
          floor==null?pending:floor>row[key]?"不可缩":fmt(floor,2),
          paused?"已释放":row.actual?.[key]==null?pending:fmt(row.actual[key],2)]
        return <div key={key} className="grid grid-cols-[1fr_6rem] sm:grid-cols-5 items-center gap-2 border-t border-subtle py-2">
          <span>{title} <span className={desc}>{unit}</span></span>
          <div className="col-span-2 row-start-2 grid grid-cols-3 gap-2 sm:contents">
            {data.map((value,i)=><span key={labels[i]}><span className={"block sm:hidden "+desc}>{labels[i]}</span>{value}</span>)}
          </div>
          {fields?<Text type="number" aria-label={title+"（"+unit+"）"} min={min} max={max} step={step} required {...fields(key)}/>:
            <span><span className={"block sm:hidden "+desc}>{paused?"恢复规格":"期望规格"}</span>{fmt(target[key],2)}</span>}
        </div>
      })}
    </div>
    {row.state==="running"&&!loading&&row.hourlyRates&&<p className={desc}>
      {sampled?"CPU 最近采样 "+date(sampled):"CPU 等待首次采样"}
      {usage?.cores==null&&" · 需连续两次采样计算用量"}
    </p>}
    <Price row={row} values={target}/>
    <Recent change={row.lastResize}/>
  </div>
}

export function ResizeFields({row,values,fields}){
  // 轮询详情只更新用量、下界和最近结果，保留弹窗草稿及打开时的并发校验基线。
  const source=useData("sandboxes/"+row.sandboxID,3)
  return <>
    <ErrorLine error={source.error}/>
    <ResourceUse row={source.data||row} values={values} fields={fields} loading={!source.data&&!source.error}/>
  </>
}

export function VolumeFields({row,values,fields}){
  const source=useData("volumes/"+row.id,4)
  const v=source.data
  const last=v?.lastResize
  const amount=+values.sizeMB*v?.hourlyPerGiB/1024
  return <>
    <ErrorLine error={source.error}/>
    <div className="grid grid-cols-3 gap-2">
      {[[v&&v.actualMB==null?"卸载前用量":"当前用量",v?.usedBytes==null?null:v.usedBytes/1048576,"暂无采样"],
        ["可缩下界",v?.minimumMB,"暂无数据"],["实际生效",v?.actualMB,"未挂载"]].map(([label,value,missing])=>
        <div key={label}><p className={desc}>{label}</p>{value!=null?measured(value)+" MiB":v?missing:source.error?"读取失败":"读取中"}</div>)}
    </div>
    <Text label="容量（MiB）" type="number" required min={Math.min(v?.minimumMB??16,row.sizeMB)} max="8192" {...fields("sizeMB")}/>
    {amount>0&&<p aria-live="polite">存储卷试算 ¥{fmt(amount,8)} / 小时</p>}
    {last&&<p className={desc}>最近调整 {last.beforeMB} → {last.targetMB} MiB · 耗时 {last.durationMs} ms{last.reason?" · "+last.reason:""}</p>}
  </>
}
