import {useState} from "react"
import {api,useApp,useData,Data,Header,Refresh,Stats,Table,Tabs,Editor,Text,Toggle,Select,
  Link,Menu,Facts,Modal,CopyText,Status,bytes,pct,date,fmt,section,desc,line} from "./ui"

const limits=[
  ["uploadPercent","上传带宽上限（%）"],["backgroundPercent","后台带宽上限（%）"],
  ["maxUploads","并发上传上限",64],["maxSources","并发来源上限",16],
  ["cpuPercent","CPU 水位（%）"],["networkPercent","网络水位（%）"],["diskPercent","磁盘水位（%）"],
]
const switches={p2p:"启用 P2P",uploads:"允许上传",originFallback:"允许回源",crossZone:"允许跨可用区"}
const actions={preheat:"预热镜像",clean:"清理闲置缓存",stop:"暂停后台分发",resume:"恢复后台分发"}
const states={queued:"排队中",running:"执行中",succeeded:"已成功",failed:"失败"}
const yes=v=>v==null?"—":v?"开启":"关闭"
const digest=v=>v?<CopyText code text={v} label={v.length>16?v.slice(0,12)+"…":v}/>:"—"
const reasons={manual:"手动暂停",drain:"停止调度",memory:"内存压力",migration:"迁移中",cpu:"CPU",network:"网络",disk:"磁盘",io:"I/O"}
const restrictions=e=>e.reasons?.map(r=>reasons[r]||r).join(", ")
const usage=v=>v==null?"—":fmt(v)+"%"
const pair=(a,b)=><div>{a}<div className={desc}>{b}</div></div>

function Policy({pool,nodes,close}){
  const {root}=useApp()
  const title=pool.name||pool.id
  const p=pool.policy
  if(!root)return <Modal {...{title,close}}><Facts entries={{
    ...Object.fromEntries(Object.entries(switches).map(([k,label])=>[label,yes(p[k])])),
    ...Object.fromEntries(limits.map(([k,label])=>[label,p[k]])),种子节点:p.seeds.join(", ")||"—",
  }}/></Modal>
  // 将已离线的种子也保留在表单中，避免编辑带宽时隐式删除节点。
  const seeds=new Set([...p.seeds,...nodes.filter(n=>n.pool===pool.id).map(n=>n.id)])
  return <Editor {...{title,close}} initial={p} confirm="保存策略" save={v=>api("distribution/pools/"+encodeURIComponent(pool.id),
    {...v,...Object.fromEntries(limits.map(([k])=>[k,Number(v[k])]))},"PUT")}>
    {(v,field,patch)=><>
      <div className={section}>{Object.entries(switches).map(([k,label])=>
        <Toggle key={k} {...field(k)}>{label}</Toggle>)}</div>
      <div className={section}>{limits.map(([k,label,max=100])=>
        <Text key={k} {...field(k)} label={label} required type="number" min={1} max={max} step={1}/>)}</div>
      <h3 className="font-medium">种子节点</h3>
      <div className={section}>{seeds.size?[...seeds].map(id=><Toggle key={id} value={v.seeds.includes(id)}
        onChange={on=>patch({seeds:on?[...v.seeds,id]:v.seeds.filter(s=>s!==id)})}>{id}</Toggle>):"此资源池未注册节点"}</div>
    </>}
  </Editor>
}

function Command({action,node,image,close,done}){
  const title=actions[action]
  return <Editor {...{title,close,done}} confirm={title} danger={action==="clean"} message="任务已提交"
    initial={image?{scope:image.scope,image:image.image}:action==="preheat"?{scope:"public"}:{}}
    save={v=>api("distribution/nodes/"+encodeURIComponent(node.id),{action,...v})}>
    {(_,field)=><>
      <Facts entries={{节点:node.id,资源池:node.pool}}/>
      {action==="preheat"&&<>
        <Text label="共享域" required pattern="public|[a-f0-9]{64}" placeholder="public / SHA-256" {...field("scope")}/>
        <Text label="镜像摘要" required pattern="[a-f0-9]{64}" placeholder="SHA-256" {...field("image")}/>
      </>}
      {action==="clean"&&image&&<Facts entries={{共享域:image.scope,镜像摘要:image.image}}/>}
      {action==="clean"&&<p>仅清理未被引用的缓存。再次使用时需要重新下载。</p>}
    </>}
  </Editor>
}

function NodeInfo({node:n,close}){
  const e=n.effective,s=n.stats,current=fresh(n)?e.usage:null
  return <Modal title={n.id} close={close}><Facts entries={{
    资源池:n.pool,可用区:n.zone||"—",上次上报:date(n.updated),种子节点:yes(e.seed),
    P2P:yes(e.p2p),允许上传:yes(e.uploads),允许跨可用区:yes(e.crossZone),允许回源:yes(e.originFallback),
    限制原因:restrictions(e)||"—",CPU:usage(current?.cpu),网络:usage(current?.network),磁盘:usage(current?.disk),上传量:bytes(s.uploadBytes),下载量:bytes(s.downloadBytes),大校验树回源:bytes(s.verityBytes),
    ...Object.fromEntries(limits.map(([k,label])=>[label,e[k]??null])),
  }}/></Modal>
}

// 节点心跳与资源池使用相同的 15 秒新鲜度；过期速率不能当成实时吞吐。
const fresh=n=>n.updated> Date.now()/1000-15&&!n.stats.failed
const ms=v=>v==null?"—":fmt(v)+" ms"
const rate=v=>v==null?"—":bytes(v)+"/s"
// 只合计实际采到的完整计数，避免把未上报的流量当作零。
function sum(rows,key){
  return rows.length&&rows.every(r=>Number.isFinite(r[key]))?rows.reduce((v,r)=>v+r[key],0):null
}
function Summary({nodes}){
  const samples=nodes.filter(fresh).map(n=>n.stats)
  const total=k=>sum(samples,k)
  const logical=total("logicalBytes"),physical=total("physicalBytes")
  const raw=total("rawBytes"),allocated=total("allocatedBytes")
  const peer=total("peerBytes"),origin=total("originBytes"),download=total("downloadBytes")
  // 未补全的包不在 packs 中，以完整清单的去重大小计算收益，禁止使用已下载量。
  const packed=total("uniqueBytes")
  // 跨节点只对相同共享域的完整包去重，部分下载仍计入节点物理占用。
  const packs=samples.flatMap(s=>s.packs||[])
  const distinct=samples.length&&samples.every(s=>Array.isArray(s.packs))?
    [...new Map(packs.map(p=>[p.scope+"/"+p.id,p])).values()]:null
  const unique=distinct?(sum(distinct,"bytes")??(distinct.length?null:0)):null
  const hits=total("windowHits"),misses=total("windowMisses")
  return <>
    <Stats entries={{逻辑容量:bytes(logical),实际占盘:bytes(allocated),已补全:bytes(physical),节点内去重率:pct(raw&&packed>0&&packed<=raw?1-packed/raw:null),
      读窗口命中率:pct(hits!=null&&misses!=null&&hits+misses?hits/(hits+misses):null),
      直连流量:bytes(peer),内容包回源:bytes(origin),大校验树回源:bytes(total("verityBytes"))}}/>
    <div className={line}>
      <span className={desc}>有效上报 {samples.length} / {nodes.length}</span>
      <span className={desc}>内容包去重前 / 后 {bytes(raw)} / {bytes(packed)}</span>
      <span className={desc}>跨节点去重后的完整包 {bytes(unique)}</span>
      <span className={desc}>上传 {rate(total("uploadBps"))}</span>
      <span className={desc}>下载 {rate(total("downloadBps"))}</span>
      <span className={desc}>P2P 直连占下载量 {pct(peer!=null&&download?peer/download:null)}</span>
      <span className={desc}>Dragonfly 代理 {bytes(total("dragonflyBytes"))}</span>
    </div>
    <p className={desc}>同一共享域内，运行镜像和只读应用制品可按文件内容去重。工作盘、存储卷和快照不参与镜像去重。</p>
  </>
}

export function Distribution(){
  const {open,root}=useApp()
  const source=useData("distribution",5)
  const [tab,setTab]=useState("nodes"),[pool,setPool]=useState("")
  const command=(node,action,image)=>open(close=><Command {...{node,action,image,close}} done={()=>setTab("tasks")}/>)
  return <>
    <Header title="镜像分发">
      <Select aria-label="资源池" options={[["","全部资源池"],...(source.data?.pools||[]).map(p=>[p.id,p.name||p.id])]}
        value={pool} onChange={setPool}/>
      <Refresh onClick={source.reload}/>
    </Header>
    <Data source={source}>{data=>{
      const nodes=data.nodes.filter(n=>!pool||n.pool===pool)
      const images=nodes.flatMap(node=>(node.stats.images||[]).map(i=>({...i,node})))
      return <>
        <Summary nodes={nodes}/>
        <Tabs options={{nodes:"节点缓存",images:"模板镜像",tasks:"分发任务",policy:"资源池策略"}} value={tab} onChange={setTab}/>
        {tab==="nodes"&&<Table rows={nodes} empty="此范围内未注册节点" fixedLast={root} columns={[
          ["节点",n=>pair(<Link onClick={()=>open(close=><NodeInfo node={n} close={close}/>)}>{n.id}</Link>,[n.pool,n.zone].filter(Boolean).join(" · "))],
          ["状态",n=>pair(!n.updated?"未上报":n.stats.failed?<Status value="error"/>:!fresh(n)?<Status value="warning">数据过期</Status>:n.effective.paused?<Status value="paused"/>:<Status value={n.mode}/>,restrictions(n.effective))],
          ["已补全 / 实际占盘",n=>bytes(n.stats.physicalBytes)+" / "+bytes(n.stats.allocatedBytes)],
          ["CPU / 网络 / 磁盘",n=>fresh(n)?["cpu","network","disk"].map(k=>usage(n.effective.usage?.[k])).join(" / "):"—"],
          ["上传任务",n=>fresh(n)?fmt(n.stats.uploadsInFlight):"—"],
          ["队列",n=>fmt(n.stats.queue)],
          ["直连 / 内容包回源",n=>bytes(n.stats.peerBytes)+" / "+bytes(n.stats.originBytes)],
          ["Dragonfly 代理",n=>bytes(n.stats.dragonflyBytes)],
          ["上传 / 下载",n=>fresh(n)?rate(n.stats.uploadBps)+" / "+rate(n.stats.downloadBps):"—"],
          ["上次上报",n=>date(n.updated,true)],
          root&&["操作",n=><Menu items={["preheat",n.paused?"resume":"stop","clean"].map(k=>
            [actions[k],()=>command(n,k),k==="clean"?"danger":undefined])}/>],
        ]}/>}
        {tab==="images"&&<p className={desc}>冷、热启动从创建请求计至 Worker 完成 runsc 启动和初始化，不含首次命令。</p>}
        {tab==="images"&&<Table rows={images} empty="节点尚未上报模板镜像" rowKey={i=>[i.node.id,i.scope,i.image].join("/")} columns={[
          ["镜像摘要",i=>digest(i.image)],["共享域",i=>digest(i.scope)],["节点",i=>i.node.id],
          ["模板逻辑大小",i=>bytes(i.logicalBytes)],
          ["节点独占 / 共享",i=>bytes(i.addedBytes)+" / "+bytes(i.sharedBytes)],
          ["缓存进度",i=>pair(pct(i.bytes&&i.cachedBytes!=null?i.cachedBytes/i.bytes:null),bytes(i.cachedBytes)+" / "+bytes(i.bytes))],
          ["热点覆盖",i=>pair(pct(i.hotBytes&&i.hotCachedBytes!=null?i.hotCachedBytes/i.hotBytes:null),bytes(i.hotCachedBytes)+" / "+bytes(i.hotBytes)),i=>i.hotBytes],
          ["首次挂载",i=>ms(i.mountMs)],
          ["冷启动 / 热启动",i=>ms(i.coldMs)+" / "+ms(i.warmMs)],
          root&&["操作",i=><div className={line}><Link onClick={()=>command(i.node,"preheat",i)}>预热镜像</Link>
            <Link danger onClick={()=>command(i.node,"clean",i)}>清理闲置缓存</Link></div>],
        ]}/>}
        {tab==="tasks"&&<Table rows={data.commands.filter(c=>!pool||nodes.some(n=>n.id===c.node))} empty="暂无分发任务" columns={[
          ["提交时间",c=>date(c.created)],["节点","node"],["操作",c=>actions[c.action]||c.action],["镜像摘要",c=>digest(c.image)],
          ["共享域",c=>digest(c.scope)],["状态",c=><Status value={c.status}>{states[c.status]}</Status>],["任务 ID",c=>digest(c.id)],
        ]}/>}
        {tab==="policy"&&<Table rows={data.pools.filter(p=>!pool||pool===p.id)} empty="暂无资源池" columns={[
          ["资源池",p=>pair(p.name||p.id,p.name&&p.id)],["P2P",p=>yes(p.policy.p2p)],["允许上传",p=>yes(p.policy.uploads)],
          ["允许跨可用区",p=>yes(p.policy.crossZone)],["种子节点",p=>p.policy.seeds.length],
          ["操作",p=><Link onClick={()=>open(close=><Policy pool={p} nodes={nodes} close={close}/>)}>{root?"编辑策略":"查看策略"}</Link>],
        ]}/>}
      </>
    }}</Data>
  </>
}
