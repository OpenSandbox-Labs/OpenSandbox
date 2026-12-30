import { Registry } from "./registry"
import { useState } from "react"
import { Plus, Cube, Terminal, Folder, Globe, FileDocument, Camera } from "@openai/apps-sdk-ui/components/Icon"
import { ConnectionGuide, keyState } from "./connect"
import { useApp, useData, useListState, query, api, serviceError, date, now, fmt, mb, bytes, contains, line, section, desc, Refresh, Header, Btn, Link, Menu, Table, Text, Toggle, Select, Tabs, Search, Data, Status, Editor, CopyText, Modal, Facts, Secret, useRemove, ErrorLine, Empty } from "./ui"
import { Addons, Shape, PoolField, useCreate, shape, spec, extras, ports } from "./instances"
import { keyPolicy, scopeFields, ScopeForm, ScopeLabel } from "./keyscope"
import { volumeTypes } from "./session-actions"
import { VolumeFields } from "./resize"

const named = {required:true,maxLength:48,pattern:"[A-Za-z_][A-Za-z0-9_\\-]{0,47}",title:"以字母或下划线开头，可包含数字、短横线"}
const id = r => <CopyText text={r.id} code/>
const resource = r => <div className="grid gap-1"><span className="font-medium">{r.name}</span><span className={desc}>{id(r)}</span></div>
const controls = (r,children) => <div className={line}>{children}</div>
const command = s => s?<code className="px-1.5 py-1 rounded-md bg-surface-secondary text-sm">{s}</code>:"—"
const states = {"":"全部状态",ready:"就绪",building:"构建中",failed:"失败"}
function view(r){return <><Status value={r.status}/>{r.lastError&&r.status==="ready"&&<p className="text-xs text-warning mt-1">上次更新失败</p>}</>}

export function Market(){
  const {open,writable}=useApp()
  const source=useData("market")
  const community=useData(writable?"templates/community":null)
  const create=useCreate()
  const [q,search]=useListState("q"), [group,change]=useListState("group")
  const icons={base:Cube,web:Globe,node:Terminal,"code-interpreter-v1":FileDocument,workspace:Folder,"all-in-one":Camera}
  const rows=[...(source.data||[]),...(community.data||[])].filter(r=>(!group||r.group===group)&&contains(q,r.title,r.name,r.description))
  return <>
    <Header title="模板市场"><Search value={q} onChange={search} placeholder="搜索模板、语言或工具"/></Header>
    <Tabs value={group} onChange={change} options={{"":"全部",Base:"基础环境",Code:"代码执行",SWE:"软件开发",Web:"Web 服务","All-in-One":"综合环境",...(writable&&{community:"社区"})}}/>
    <ErrorLine error={community.error}/>
    <Data source={source}>{()=>rows.length?<div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">{rows.map(r=>{
      const Icon=icons[r.id]||Cube
      return <article key={r.id} className="flex flex-col gap-4 rounded-2xl border border-default p-5">
        <div className="flex items-center gap-3"><span className="p-2 bg-surface-secondary rounded-xl"><Icon className="size-6"/></span>
          <div><h2 className="text-base font-semibold"><Link onClick={()=>open(close=>r.group==="community"?<TemplateForm base={r} close={close}/>:<TemplateInfo row={r} close={close}/>)}>{r.group==="community"?"社区 · ":"官方 · "}{r.title}</Link></h2><p className={desc}><CopyText text={r.id} code/></p></div>
        </div>
        <p className="flex-1">{r.description}</p>
        <p className={desc}>{spec(r)}</p>
        {r.group==="community"?<Btn onClick={()=>open(close=><TemplateForm base={r} close={close}/>)}>审阅并导入</Btn>:<div className={line}><Btn primary onClick={()=>create(r)}>创建沙箱</Btn><Btn onClick={()=>open(close=><TemplateForm base={r} close={close}/>)}>自定义模板</Btn></div>}
      </article>
    })}</div>:<Empty>没有匹配的模板</Empty>}</Data>
  </>
}

const access={all:"全部地址",allow:"仅允许指定来源",deny:"拒绝指定来源"}
function KeyForm({row,close,done}){
  const initial={mode:"all",...row,...scopeFields(row?.policy),cidrs:row?.cidrs?.join("\n")||"",expiry:row?.expiresAt?date(row.expiresAt).replace(" ","T"):""}
  function save(v){
    const body={description:v.description,...keyPolicy(v,ports),mode:v.mode,cidrs:v.cidrs.split(/[\s,，]+/).filter(Boolean),
      ...(v.expiry!==initial.expiry&&{expiresAt:v.expiry?new Date(v.expiry).getTime()/1000:null}),vpc:v.vpc||""}
    return row?api("keys/"+row.id,body,"PATCH"):api("keys",body)
  }
  return <Editor title={row?"修改 API Key":"创建 API Key"} {...{initial,close,save,done}} confirm={row?"保存":"创建"} message={row?"已更新设置":false}>
    {(v,f,patch)=><>
      <Text label="用途" required maxLength={120} {...f("description")}/>
      {!row?.mcpTools&&<ScopeForm {...{v,f,patch}}/>}
      <Text label="到期时间" type="datetime-local" step="1" hint="按浏览器时区设置。留空长期有效。" {...f("expiry")}/>
      <Select label="访问控制" options={access} {...f("mode")}/>
      {v.mode!=="all"&&<Text label="来源 IP 或 CIDR" placeholder="每行一项" multiline={3} required {...f("cidrs")}/>}
      <Text label="VPC 标识" hint="选填，需由管理员配置来源网段映射。" {...f("vpc")}/>
    </>}
  </Editor>
}
export function Keys(){
  const [tab,select]=useListState("tab","keys"),[q,search]=useListState("q")
  const [state,filter]=useListState("state")
  const source=useData(tab)
  const {open}=useApp()
  const remove=useRemove()
  const reveal=r=>{if(r.secret)open(close=><Secret title="保存 API Key" value={r.secret} close={close}/>)}
  const edit=row=>open(close=><KeyForm {...{row,close}} done={reveal}/>)
  const revoke=r=>open(close=><Editor title="撤销调试密钥" close={close} confirm="撤销" danger
    save={()=>api("keys/"+r.id,null,"DELETE")} message="已撤销调试密钥">
    <p>{r.description} · {r.masked}</p>
  </Editor>)
  const guide=id=>open(close=><ConnectionGuide close={close} selected={id} create={()=>edit()}/>)
  const reset=r=>open(close=><Editor title="重置 API Key" {...{close}} danger confirm="重置" save={()=>api("keys/"+r.id+"/reset",{})} done={reveal} message={false}>
    <p>重置 {r.masked} 后，原密钥和由它签发的访问令牌立即失效。</p>
  </Editor>)
  const toggle=r=>open(close=><Editor title={(r.enabled?"停用":"启用")+" API Key"} {...{close}} danger={r.enabled} confirm={r.enabled?"停用":"启用"}
    save={()=>api("keys/"+r.id,{enabled:!r.enabled},"PATCH")}><p>{r.description} · {r.masked}</p></Editor>)
  const addSecret=()=>open(close=><Editor {...{close}} title="创建密文" confirm="创建" save={v=>api("secrets",v)}>
    {(_,f)=><>
      <Text label="密文名称" {...named} {...f("name")}/>
      <Text type="password" required autoComplete="new-password" label="密文值" maxLength={2048} {...f("value")}
        hint="创建后无法回显。实例通过环境变量引用时，沙箱内的程序可以读取该值。"/>
    </>}
  </Editor>)
  return <>
    <Header title="API Keys"><Refresh onClick={source.reload}/>
      {tab==="keys"&&<Btn onClick={()=>guide()}>接入示例</Btn>}
      <Btn primary onClick={()=>tab==="keys"?edit():addSecret()}><Plus/>{tab==="keys"?"创建 API Key":"创建密文"}</Btn>
    </Header>
    <Tabs value={tab} onChange={key=>{select(key);search("")}} options={{keys:"API Keys",secrets:"环境变量密文"}}/>
    <div className={line}>
      <Search value={q} onChange={search} placeholder="搜索用途、名称或 ID"/>
      {tab==="keys"&&<Select aria-label="密钥状态" value={state} onChange={filter} options={{"":"全部状态",enabled:"可用",disabled:"已停用",expired:"已过期"}}/>}
    </div>
    <Data source={source}>{list=>tab==="keys"?
      <Table remember="keys" rows={list.filter(r=>(!state||keyState(r)===state)&&contains(q,r.description,r.masked,r.id,r.policy?.sandboxID,r.policy?.templateID))} fixedLast empty={q||state?"没有匹配的 API Key":"暂无 API Key"} columns={[
        ["API Key / 主体",r=><div className="grid gap-1"><code>{r.masked}</code><span className={desc}>{id(r)}</span></div>],
        ["用途","description"],["状态",r=><Status value={keyState(r)}/>],["权限范围",r=><ScopeLabel row={r}/>],
        ["访问控制",r=><span title={r.cidrs?.join("\n")}>{access[r.mode]}{r.vpc?" · "+r.vpc:""}</span>],
        ["创建人","createdBy"],["创建时间",r=>date(r.createdAt),r=>r.createdAt],["到期时间",r=>r.expiresAt?date(r.expiresAt):"长期有效",r=>r.expiresAt||Infinity],
        ["操作",r=>r.debug?<Link danger onClick={()=>revoke(r)}>撤销</Link>:<div className={line}><Link onClick={()=>edit(r)}>修改</Link><Menu items={[
          ["接入示例",()=>guide(r.id)],[r.enabled?"停用":"启用",()=>toggle(r)],["重置密钥",()=>reset(r)],["删除",()=>remove("keys",{...r,name:r.masked},"API Key"),"danger"],
        ]}/></div>],
      ]}/>:<Table remember="secrets" rows={list.filter(r=>contains(q,r.name,r.id))} empty="暂无密文" columns={[
        ["名称 / ID",resource],["创建时间",r=>date(r.createdAt),r=>r.createdAt],
        ["操作",r=><Link danger onClick={()=>remove("secrets",r,"密文","已经注入的变量不会被撤销。")}>删除</Link>],
      ]}/>}</Data>
  </>
}

function DomainForm({row:r,close}){
  function save(v){
    const payload={tls:v.tls,...(!r&&{name:v.name}),...(v.certificate||v.privateKey?{certificate:v.certificate,privateKey:v.privateKey}:{})}
    return r?api("domains/"+r.id,payload,"PATCH"):api("domains",payload)
  }
  return <Editor title={r?"更新证书":"绑定域名"} initial={{name:r?.name,tls:r?.tls||"1.3"}} {...{close,save}} confirm={r?"更新":"绑定"}>
    {(v,f)=><>
      <Text {...f("name")} required disabled={!!r} label="域名" placeholder="api.example.com 或 *.apps.example.com"
        hint="精确域名用于 API，通配域名用于实例端口。DNS 和入口转发由部署方管理。"/>
      <Select label="最低 TLS 版本" {...f("tls")} options={["1.3","1.2"]}/>
      <Text label="证书链（PEM）" required={!!r||!!v.privateKey} multiline={4} {...f("certificate")}/>
      <Text label="私钥（PEM）" required={!!r||!!v.certificate} autoComplete="off" multiline={4} {...f("privateKey")}/>
    </>}
  </Editor>
}

export function Domains(){
  const {owner}=useApp()
  const [tab,select]=useListState("networkTab","rules")
  const create=useCreate()
  return <>
    <Header title="网络管理"><Btn primary onClick={()=>create(undefined,true)}><Plus/>创建沙箱</Btn></Header>
    <Tabs value={tab} onChange={select} options={{rules:"出网与凭证",...(owner&&{domains:"域名管理"}),audit:"出站审计"}}/>
    {tab==="domains"&&owner?<DomainList/>:tab==="audit"?<OutboundHistory/>:<NetworkRules/>}
  </>
}

function NetworkRules(){
  const source=useData("sandboxes",15)
  const [q,search]=useListState("networkFilter")
  // 实例列表只读取公开的网络配置，凭证值从不回填。
  return <>
    <div className={line}><Search value={q} onChange={search} placeholder="搜索沙箱 ID 或名称"/><Refresh onClick={source.reload}/></div>
    <p className={desc}>创建沙箱时展开「出网与凭证注入」配置规则。运行中用 E2B SDK 的 updateNetwork 更新规则或轮换凭证。</p>
    <Data source={source}>{rows=><Table rows={rows.filter(r=>contains(q,r.sandboxID,r.metadata?.name))} empty="暂无匹配的沙箱" columns={[
      ["沙箱 ID",r=><CopyText text={r.sandboxID} code/>],["名称",r=>r.metadata?.name||"—"],
      ["允许出网",r=>r.network?.allowOut?.join("、")||(r.allowInternetAccess?"公网":"无")],
      ["拒绝出网",r=>r.network?.denyOut?.join("、")||"—"],
    ]}/>}</Data>
  </>
}

function OutboundHistory(){
  const [q,search]=useListState("outboundFilter")
  const [action,pick]=useListState("outboundAction","outbound_allowed,outbound_refused")
  const source=useData("events?"+query({action,q:q.trim()}),10)
  return <>
    <div className={line}><Search value={q} onChange={search} placeholder="搜索沙箱 ID 或请求 ID"/>
      <Select aria-label="出站结果" value={action} onChange={pick} options={{"outbound_allowed,outbound_refused":"全部结果",outbound_allowed:"放行",outbound_refused:"拒绝"}}/>
      <Refresh onClick={source.reload}/></div>
    <Data source={source}>{rows=><Table rows={rows} empty="暂无出站记录" columns={[
      ["发生时间",r=>date(r.ts)],["沙箱 ID",r=><CopyText text={r.sid} code/>],
      ["代理决定",r=>r.action==="outbound_allowed"?"放行":"拒绝"],["目标与状态码","state"],
      ["请求 ID",r=><CopyText text={r.rid} code/>],
    ]}/>}</Data>
  </>
}

function DomainList(){
  const {open}=useApp()
  const source=useData("domains",15)
  const [q,search]=useListState("q")
  const remove=useRemove()
  const form=row=>open(close=><DomainForm {...{row,close}}/>)
  return <>
    <div className={line}><Refresh onClick={source.reload}/><Btn primary onClick={()=>form()}><Plus/>绑定域名</Btn></div>
    <Search value={q} onChange={search} placeholder="搜索域名"/>
    <Data source={source}>{list=><Table remember="domains" rows={list.filter(r=>contains(q,r.name))} fixedLast empty="暂无域名" columns={[
      ["域名",r=><CopyText text={r.name}/>],["用途",r=>r.type==="control"?"API 访问":"实例端口"],
      ["状态",r=>r.status==="pending"?<Status value="pending">待上传证书</Status>:<Status value={Date.parse(r.certExpires)<Date.now()?"expired":r.status}/>],
      ["最低 TLS","tls"],["入口端口","port"],["证书过期时间",r=>date(r.certExpires)],
      ["操作",r=><div className={line}><Link onClick={()=>form(r)}>{r.status==="ready"?"更新证书":"上传证书"}</Link>
        <Link danger onClick={()=>remove("domains",r,"域名","此域名的访问将在配置刷新后停止。")}>解绑</Link></div>],
    ]}/>}</Data>
  </>
}
export function Images(){
  const source=useData("images",15)
  return <>
    <Header title="镜像缓存"><Refresh onClick={source.reload}/></Header>
    <Data source={source}>{list=><Table rows={list} empty="暂无已注册镜像" rowKey={r=>r.pool+r.id+r.status} columns={[
      ["镜像名称","name"],["镜像摘要",r=><CopyText text={r.id} compact code/>],["资源池","pool"],["状态",view],
      ["执行进程数","nodes"],["大小",r=>bytes(r.size)],["使用次数","hits"],["最近心跳",r=>date(r.updated)],
    ]}/>}</Data>
  </>
}

function TemplateForm({ row:r, base, close, job }){
  const {notify,go,refresh}=useApp()
  const [target,setTarget]=useState(r?.id)
  const source=useData("market")
  const images=useData("images")
  const artifacts=useData("artifacts")
  const preset=t=>({...shape(t),base:t.base||t.id,description:t.description||"",initCommand:t.initCommand||"",startCommand:t.startCommand||"",
    periodicCommand:t.periodicCommand||"",intervalSeconds:t.intervalSeconds||60,
    readyCommand:t.readyCommand||"",ports:t.network?.allowedPorts?.join(", ")||"",volumeMounts:t.volumeMounts||[]})
  const initial={name:r?.name||job?.name||"",imageDigest:r?.imageDigest||job?.imageDigest||"",artifactDigest:r?.artifactDigest||"",...preset(r||base||{id:"base",cpuCount:1,memoryMB:256,diskSizeMB:64})}
  async function save(v){
    const payload={name:v.name,base:v.base,description:v.description,initCommand:v.initCommand,startCommand:v.startCommand,
      readyCommand:v.readyCommand,periodicCommand:v.periodicCommand,intervalSeconds:+v.intervalSeconds,...shape(v),...extras(v)}
    if(v.imageDigest) payload.imageDigest=v.imageDigest
    if(v.artifactDigest||r?.artifactDigest) payload.artifactDigest=v.artifactDigest||null
    const out=await (target?api("templates/"+target,payload,"PATCH"):api("templates",payload))
    if(out.lastError){
      // 失败模板也已有资源 ID；原地重试不能再创建一个同名模板。
      setTarget(out.id)
      refresh()
      throw new Error(out.lastError)
    }
    return out
  }
  function done(result) {
    if(base) go("templates")
    notify(result.lastError||"模板构建完成",!!result.lastError)
  }
  return <Editor {...{initial,save,done,close}} title={r?"修改模板":"创建模板"} width="lg" confirm="保存并构建" message={false}>
    {(v,f,patch)=><>
      <ErrorLine error={source.error||artifacts.error}/>
      {base?.group==="community"&&<p>社区脚本会在沙箱内运行。请核对以下命令，避免挂载敏感数据。</p>}
      <div className={section}>
        <Text label="模板名称" {...named} placeholder="my-workspace" {...f("name")}/>
        <Select label="基础环境" value={v.base} options={source.data?.map(t=>[t.id,t.title])||[v.base]} disabled={!!target}
          onChange={key=>patch(preset(source.data.find(t=>t.id===key)))}/>
        <Select wide label="运行镜像摘要" options={{"":"执行端当前版本",...(v.imageDigest&&{[v.imageDigest]:v.imageDigest}),...Object.fromEntries((images.data||[]).filter(i=>i.status==="ready").map(i=>[i.id,i.name+" · "+i.id]))}} {...f("imageDigest")}/>
        {(!!artifacts.data?.length||!!r?.artifactDigest)&&<Select wide label="只读应用制品" options={{"":"无",...(r?.artifactDigest&&{[r.artifactDigest]:r.artifactDigest}),
          ...Object.fromEntries((artifacts.data||[]).map(a=>[a.digest,a.name+" · "+a.digest]))}} {...f("artifactDigest")}/>}
        <Text wide label="描述" maxLength={400} {...f("description")}/>
      </div>
      <Shape f={f}/>
      <div className={section}>
        <Text wide label="初始化命令" multiline={2} maxLength={4096} placeholder="在启动前运行，5 秒内完成" {...f("initCommand")}/>
        <Text label="启动命令" multiline={3} maxLength={4096} placeholder="选填，每次启动时运行" {...f("startCommand")}/>
        <Text label="就绪检查" multiline={3} maxLength={4096} placeholder="选填，退出码 0 表示就绪" {...f("readyCommand")}/>
        <Text label="周期任务" wide={!v.periodicCommand} multiline={2} maxLength={4096} placeholder="选填，只在运行时执行" {...f("periodicCommand")}/>
        {v.periodicCommand&&<Text label="间隔（秒）" type="number" min="1" max="86400" required hint="上次完成后起算，连续失败三次停止。" {...f("intervalSeconds")}/>}
        <p className={desc+" sm:col-span-2"}>构建试跑不注入环境变量或存储卷。实例创建后才会使用这些配置。</p>
      </div>
      {!!r?.envNames?.length&&<p>已配置 {r.envNames.join("、")}。添加环境变量会替换原有配置。 <Link onClick={()=>patch({env:v.env?undefined:[]})}>{v.env?"保留原值":"清空"}</Link></p>}
      <Addons {...{v,patch}} template/>
    </>}
  </Editor>
}

const cacheModes={off:"不预热",all:"全部节点",replicas:"指定副本数",smart:"智能动态",predict:"趋势预测"}
const cacheStates={ready:"已就绪",pending:"等待就绪",failed:"预热失败",offline:"离线",evicting:"回收中"}
function ImageCache({row:r,close}){
  const path="templates/"+r.id+"/image-cache"
  const source=useData(path,3)
  const title="镜像预热 · "+r.name
  const s=source.data
  if(!s)return <Modal {...{title,close}}><Data source={source}/></Modal>
  // 绑定打开时的构建，轮询只更新节点状态，保留用户尚未保存的选择。
  const initial={mode:s.mode,replicas:s.replicas||1,poolID:s.poolID||""}
  function save(v){
    const expectedBuild=r.build
    if(v.mode==="off")return api(path,{expectedBuild},"DELETE")
    return api(path,{mode:v.mode,poolID:v.poolID,expectedBuild,...(v.mode==="replicas"&&{replicas:+v.replicas})})
  }
  return <Editor {...{title,close,initial,save}} width="lg" confirm="保存" disabled={s.build!==r.build}>
    {(v,f)=><>
      {/* 预热接口的 digest 只标识应用制品。构建变化后，列表中的运行镜像摘要已过期。 */}
      <Facts entries={{当前策略:cacheModes[s.mode],就绪节点:s.ready+" / "+s.desired,
        运行镜像摘要:s.build===r.build&&r.imageDigest?<CopyText text={r.imageDigest} code/>:undefined,
        只读应用制品摘要:s.digest?<CopyText text={s.digest} code/>:"无"}}/>
      {s.build!==r.build&&<p className={desc}>模板构建已变化，请刷新模板列表后重试。</p>}
      <div className={section}>
        <Select label="预热策略" options={cacheModes} {...f("mode")}/>
        {v.mode!=="off"&&<PoolField f={f}/>}
        {v.mode==="replicas"&&<Text label="副本数" type="number" required min="1" max="1024" step="1" {...f("replicas")}/>}
      </div>
      <p className={desc}>{v.mode==="predict"?"按最近一分钟创建量及环比增量预测下一分钟需求。":v.mode==="smart"?"按最近 60 秒的创建次数分配节点，每次对应一台，最多使用全部可用节点。":v.mode==="replicas"?"每个节点保留一份副本。":""}节点缺少运行镜像时会尝试拉取。镜像预热不会启动空白实例。</p>
      {!!s.nodes.length&&<Table rows={s.nodes} rowKey={n=>n.node} columns={[
        ["节点",n=>n.node],["状态",n=>n.status==="failed"?serviceError(n.error)||cacheStates.failed:cacheStates[n.status]],
        ["缓存命中",n=>n.hit==null?"—":n.hit?"是":"否"],
        ["耗时",n=>n.durationMs==null?"—":fmt(n.durationMs)+" ms"]
      ]}/>}
    </>}
  </Editor>
}

function Prewarm({row:r,close}){
  const {open,me}=useApp()
  const path="templates/"+r.id+"/prewarm"
  const info=useData(path,3)
  // 固定打开伸缩弹窗时的规则版本，避免后台轮询让旧输入覆盖新目标。
  function scale(s){
    return open(close=><Editor title="调整空闲目标" close={close} confirm="应用伸缩"
      initial={{replicas:s.rule.replicas??s.rule.minIdle}}
      save={v=>api(path+"/scale",{replicas:+v.replicas,expectedRule:s.rule.id,expectedRevision:s.rule.revision??0})}>
      {(v,f)=><>
        <Text label="目标空闲数" type="number" required min="0" max={s.rule.maxIdle} step="1" {...f("replicas")}/>
        <p className={desc}>仅补充或释放空闲实例，已领取的会话不受影响。</p>
      </>}
    </Editor>)
  }
  const rule=r.prewarm||{}
  const initial={enabled:!!r.prewarm,adaptive:!!rule.demandWindowSeconds,window:rule.demandWindowSeconds??60,history:rule.historyWindows??"",
    predictive:!!rule.predictionPeriodSeconds,period:rule.predictionPeriodSeconds??86400,
    elastic:!!rule.autoscaling,maxCPU:rule.autoscaling?.max.cpuCount,maxMemory:rule.autoscaling?.max.memoryMB,minIdle:rule.minIdle??1,maxIdle:rule.maxIdle??1,ttlSeconds:rule.ttlSeconds??300,poolID:rule.poolID||""}
  function save(v){
    return v.enabled?api(path,{
      ...(v.adaptive&&{demandWindowSeconds:+v.window}),
      // 切回固定目标时，隐藏的历史和周期配置不能随表单提交。
      ...(v.adaptive&&v.history&&{historyWindows:+v.history}),
      ...(v.adaptive&&v.predictive&&{predictionPeriodSeconds:+v.period}),
      ...(v.elastic&&{autoscaling:{min:{cpuCount:+r.cpuCount,memoryMB:+r.memoryMB},max:{cpuCount:+v.maxCPU,memoryMB:+v.maxMemory}}}),
      minIdle:+v.minIdle,maxIdle:+v.maxIdle,ttlSeconds:+v.ttlSeconds,poolID:v.poolID,expectedBuild:r.build})
      :api(path,{expectedBuild:r.build},"DELETE")
  }
  return <Editor {...{close,initial,save}} title={"预热 · "+r.name} confirm="保存">
    {(v,f)=><>
      <Data source={info}>{s=><>
        <Facts entries={{...(s.rule&&{空闲目标:<span className={line}>{s.rule.replicas??s.rule.minIdle}<Link onClick={()=>scale(s)}>调整</Link></span>}),
          空闲实例:s.idle,启动中:s.starting,累计命中:s.hits,最近到期:s.expiresAt?date(s.expiresAt):undefined,
          ...Object.fromEntries(s.latencies.map(t=>[t.layer==="warm"?"预热命中":"镜像启动",t.count+" 次 · 平均 "+fmt(t.averageMs)+" ms"]))}}/>
        <ErrorLine error={s.rule?.lastError}/>
      </>}</Data>
      <Toggle {...f("enabled")}>启用空白实例预热</Toggle>
      {v.enabled&&<>
        <div className={section}>
          <Text label="最少空闲数" type="number" required min="0" max={v.maxIdle} {...f("minIdle")}/>
          <Text label="最大空闲数" type="number" required min="1" max="2" {...f("maxIdle")}/>
          <Text label="空闲有效期（秒）" type="number" required min="2" max="3600" {...f("ttlSeconds")}/>
          <PoolField f={f}/>
        </div>
        <Toggle {...f("adaptive")}>按近期创建量补池</Toggle>
        {v.adaptive&&<>
          <Text label="统计窗口（秒）" type="number" required min="10" max="600" {...f("window")}/>
          <Text label="历史窗口数" type="number" min="3" max="12" step="1" hint="可选，填 3–12。用此前各窗口创建数的中位数保留空位，持续低谷时自动回收。" {...f("history")}/>
          <Toggle {...f("predictive")}>预测周期性需求</Toggle>
          {v.predictive&&<>
            <Text label="预测周期（秒）" type="number" required min={2*v.window} max="86400" {...f("period")}/>
            <p className={desc}>周期至少为统计窗口的两倍。参考过去三个周期同一时段的创建量中位数，提前补池。</p>
          </>}
        </>}
        {me.autoscalingEngine==="local-cgroup"&&<Toggle {...f("elastic")}>为自动弹性实例预热</Toggle>}
        {v.elastic&&<div className={section}>
          <Text label="CPU 上限（核）" type="number" step=".25" min={r.cpuCount} max="16" required {...f("maxCPU")}/>
          <Text label="内存上限（MiB）" type="number" min={r.memoryMB} max="32768" required {...f("maxMemory")}/>
        </div>}
        <p className={desc}>{v.adaptive?"按窗口内的创建数调整空闲目标，手动调整将停止自动补池。":"保存时预热至最大数，之后按最少空闲数补充。"}{v.elastic?"以模板规格为下限，按上限占用配额。创建时请选择相同的弹性范围。":"预热占用运行配额。"}</p>
      </>}
    </>}
  </Editor>
}

function TemplateInfo({row:r,close}){
  const {open,writable,owner}=useApp()
  const create=useCreate()
  const [selected,set]=useState("")
  const path="templates/"+r.id
  const source=useData(writable&&!r.builtIn?path+"/versions":null)
  const images=useData(r.builtIn?"images":null)
  const ids=[...new Set((images.data||[]).filter(i=>i.status==="ready"&&i.name===r.image).map(i=>i.id))]
  const {current,versions=[],aliases={},published,canary}=source.data||{}
  const t=versions.find(v=>v.build===(selected||current))||r
  const tags=Object.keys(aliases).filter(a=>aliases[a]===t.build)
  const target={build:t.build,expectedBuild:current}
  const share=()=>open(close=><Editor title={published?"撤回社区模板":"发布到社区"} close={close} confirm={published?"撤回":"发布"}
    save={()=>api(path+"/community",target,published?"DELETE":"POST")}>
    <p>{published?"已导入的副本不受影响。":"所有工作区将看到名称、描述、规格、端口和全部命令。请确认脚本中没有凭据。新版本需重新发布。"}</p>
  </Editor>)
  const split=()=>open(close=><Editor title="灰度分流" close={close} confirm="保存" initial={{percent:canary?.percent||10}}
    save={v=>api(path+"/canary",{...target,percent:+v.percent})}>
    {(v,f)=><Text label="未指定版本的新建流量（%）" type="number" min="1" max="100" required {...f("percent")}/>}
  </Editor>)
  const stop=()=>open(close=><Editor title="停止灰度" close={close} confirm="停止" save={()=>api(path+"/canary",target,"DELETE")}><p>新建流量将回到当前版本。</p></Editor>)
  const rollback=()=>open(close=><Editor title="切换当前版本" confirm="切换版本" close={close} save={()=>api(path+"/rollback",target)}>
    <p>将 {r.name} 切换到 {date(t.updatedAt)} 构建的版本。已创建的沙箱不受影响，未领取的预热实例将释放。</p>
    <CopyText text={t.build} code/>
  </Editor>)
  const alias=()=>open(close=><Editor title="设置别名" close={close} confirm="保存" save={v=>api(path+"/aliases",{...target,alias:v.name})}>
    {(v,f)=><>
      <Text label="版本别名" {...named} placeholder="stable" {...f("name")}/>
      <Facts entries={{模板:r.name,目标版本:<CopyText text={t.build} code/>,原版本:aliases[v.name]}}/>
    </>}
  </Editor>)
  const untag=tag=>open(close=><Editor title="移除别名" danger close={close} confirm="移除"
    save={()=>api(path+"/aliases/"+tag,{expectedBuild:current},"DELETE")}><p>从 {r.name} 移除别名 {tag}？</p></Editor>)
  return <Modal title={r.title||r.name} width="lg" close={close}>
    <ErrorLine error={source.error||images.error}/>
    {!!versions.length&&<div className={line}>
      <div className="flex-1 min-w-44"><Select aria-label="构建版本" value={t.build} onChange={set} options={versions.map(v=>[v.build,
        (v.build===current?"当前 · ":"")+date(v.updatedAt)+" · "+v.build.slice(-8)+(v.protected?" · 受保护":"")])}/></div>
      {!t.protected&&<>
        <Btn primary onClick={()=>create({...t,name:r.name,templateVersion:t.build})}>按此版本创建</Btn>
        <Menu label="版本操作" items={[owner&&t.build===current&&[published?"撤回社区模板":"发布到社区",share],owner&&t.build!==current&&["灰度分流",split],owner&&canary&&["停止灰度",stop],t.build!==current&&["设为当前版本",rollback],["设置别名",alias],...tags.map(a=>["移除别名 "+a,()=>untag(a)])]}/>
      </>}
    </div>}
    {t.protected?<p>该版本包含受保护的环境变量。</p>:<Facts entries={{模板ID:id(r),状态:view(r),构建版本:t.build&&<CopyText text={t.build} code/>,
      灰度:canary?canary.percent+"% · "+canary.build:undefined,别名:tags.join("、")||undefined,基础环境:t.base,镜像:t.image+(t.readOnlyRoot?" · 只读":""),
      运行镜像摘要:t.builtIn?ids.map(d=><CopyText text={d} code key={d}/>):t.imageDigest&&<CopyText text={t.imageDigest} code/>,
      只读应用制品摘要:t.artifactDigest&&<CopyText text={t.artifactDigest} code/>||undefined,
      ...Object.fromEntries((t.artifact?.layers||[]).map(l=>["只读 /"+l.role,<CopyText text={l.digest} code/>])),
      运行环境:[t.runtime,t.architecture].filter(Boolean).join(" · ")||undefined,语言:t.languages?.join("、"),规格:t.cpuCount?spec(t):undefined,描述:t.description||undefined,
      初始化:t.initCommand&&command(t.initCommand)||undefined,启动命令:command(t.startCommand),就绪检查:command(t.readyCommand),
      周期任务:t.periodicCommand?<>{command(t.periodicCommand)} · 每隔 {t.intervalSeconds||60} 秒</>:undefined,端口:t.network?.allowedPorts?.join(", ")||"未开放",
      环境变量:t.envNames?.join("、")||"—",挂载卷:t.volumeMounts?.map(m=>m.name+" → "+m.path+(m.readOnly?" (只读)":"")).join("\n")||"—"}}/>}
    {!!r.history?.length&&<>
      <h3 className="font-semibold">构建历史</h3>
      <Table rows={r.history} columns={[["版本",r=>id(r)],["状态",r=><Status value={r.status}/>],
        ["开始时间",r=>date(r.createdAt)],["耗时",r=>fmt(r.ms)+" ms"],["说明",r=><div className="max-w-64 whitespace-normal">{r.message}</div>]]}/>
    </>}
  </Modal>
}

function DockerJobs({close}){
  const {open}=useApp()
  const source=useData("templates/dockerfile",5)
  const {base,jobs=[]}=source.data||{}
  const submit=()=>open(close=><Editor title="提交 Dockerfile" close={close} width="lg" confirm="排队构建"
    initial={{dockerfile:"FROM "+base+"\nCOPY . /app/\nWORKDIR /app\nRUN test -f hello.txt",files:'{"hello.txt":"Hello"}'}}
    save={v=>api("templates/dockerfile",{...v,files:JSON.parse(v.files)})}>
    {(v,f)=><>
      <Text label="模板名称" {...named} {...f("name")}/>
      <Text label="Dockerfile" required multiline={6} maxLength={16384} {...f("dockerfile")}/>
      <Text label="构建上下文" required multiline={5} hint="用 JSON 填写相对路径和文本内容。不要上传凭据。" {...f("files")}/>
    </>}
  </Editor>)
  return <Modal title="Dockerfile 构建" close={close} width="lg">
    <Data source={source}>{()=> <>
      {base?<Btn primary onClick={submit}>提交构建</Btn>:<p>管理员尚未启用隔离构建。</p>}
      <Table rows={jobs} empty="暂无构建任务" columns={[
        ["名称","name"],["提交时间",r=>date(r.createdAt)],
        ["状态",r=>({queued:"排队中",building:"构建中",failed:"失败",ready:"已登记"})[r.status]],
        ["镜像摘要",r=>r.imageDigest?<CopyText compact code text={r.imageDigest}/>:"—"],
        ["操作",r=>r.imageDigest?<Link onClick={()=>open(close=><TemplateForm job={r} close={close}/>)}>创建模板</Link>:"—"]
      ]}/>
    </>}</Data>
  </Modal>
}

export function Templates(){
  const {open,go,owner,writable}=useApp()
  const source=useData("templates",8)
  const create=useCreate(),remove=useRemove()
  const [q,search]=useListState("q"),[state,select]=useListState("state")
  const form=row=>open(close=><TemplateForm {...{row,close}}/>)
  const show=row=>open(close=><TemplateInfo {...{row,close}}/>)
  return <>
    <Header title="沙箱模板">
      <Refresh onClick={source.reload}/><Btn onClick={()=>go("market")}>模板市场</Btn>
      {owner&&<Btn onClick={()=>open(close=><Registry close={close}/>)}>Docker 镜像</Btn>}
      {owner&&<Btn onClick={()=>open(close=><DockerJobs close={close}/>)}>Dockerfile 构建</Btn>}
      {writable&&<Btn primary onClick={()=>form()}><Plus/>创建模板</Btn>}
    </Header>
    <div className={line}>
      <Search value={q} onChange={search}/>
      <Select aria-label="构建状态" value={state} onChange={select} options={states}/>
    </div>
    <Data source={source}>{list=><Table remember="templates" fixedLast rows={list.filter(r=>(!state||r.status===state) && contains(q,r.id,r.name,r.description))}
      empty="暂无自定义模板" columns={[
        ["模板名称 / ID",r=><div className="grid gap-1"><Link onClick={()=>show(r)}>{r.name}</Link><span className={desc}>{id(r)}</span></div>,r=>r.name],
        ["状态",view],["规格",r=>r.cpuCount?spec(r):"—"],
        owner&&["镜像缓存",r=>r.status==="ready"?<Link onClick={()=>open(close=><ImageCache row={r} close={close}/>)}>镜像预热</Link>:"—"],
        owner&&["实例预热",r=>r.status==="ready"&&!r.envNames?.length&&!r.volumeMounts?.length&&!r.artifactDigest?
          <Link onClick={()=>open(close=><Prewarm row={r} close={close}/>)}>{r.prewarm?"已开启":"设置预热"}</Link>:"—"],
        writable&&["实例数",r=><Link onClick={()=>go("instances",{q:r.id})}>{r.instances}</Link>,r=>r.instances],
        ["最近构建",r=>date(r.updatedAt),r=>r.updatedAt],
        writable&&["操作",r=>controls(r,<><Link disabled={r.status!=="ready"||r.protected} onClick={()=>create(r)}>创建沙箱</Link>
          <Menu items={[["构建历史",()=>show(r)],!r.protected&&r.status!=="building"&&["修改模板",()=>form(r)],
            !r.protected&&r.status!=="building"&&["删除",()=>remove("templates",r,"模板","所有历史版本和别名将一并删除。"),"danger"]]}/></>)],
      ]}/>}</Data>
  </>
}

export function Snapshots(){
  const source=useData("snapshots",10)
  const {params,go,open,writable}=useApp()
  const [q,search]=useListState("q",params.get("q")||"")
  const [mode,select]=useListState("mode")
  const create=useCreate(),remove=useRemove()
  const renew=r=>open(close=><Editor title="调整快照保留期" close={close} confirm="保存"
    initial={{retentionSeconds:r.retentionSeconds||86400}}
    save={v=>api("/snapshots/"+r.id,{retentionSeconds:+v.retentionSeconds},"PATCH")}>
    {(v,f)=><>
      <Facts entries={{快照:r.name,当前到期时间:date(r.expiresAt)}}/>
      <Text label="从现在起保留（秒）" type="number" min="60" max="2592000" required {...f("retentionSeconds")}/>
    </>}
  </Editor>)
  const inspect=r=>open(close=><Modal title={r.name} close={close}>
    <Facts entries={{
      快照ID:id(r),来源实例:<CopyText text={r.source} code/>,代次:r.generation,
      恢复方式:r.memory===false?"工作盘冷启动，清空内存和临时目录":"恢复内存、进程和工作盘",
      规格:spec(r),模板版本:r.build||r.template,镜像:r.image,制品加密:r.encryption||"未记录",
      外部卷:r.restricted?"受限":r.volumeMounts?.length?"引用当前数据":"无",过期时间:date(r.expiresAt),
      元数据:Object.entries(r.metadata||{}).map(([k,v])=>k+" = "+v).join("\n")||undefined
    }}/>
    {!!r.volumeMounts?.length&&<Table rows={r.volumeMounts} columns={[
      ["卷 ID",m=><CopyText text={m.id}/>],["子目录",m=>m.subPath||"/"],["挂载路径","path"],["权限",m=>m.readOnly?"只读":"读写"]
    ]}/>}
  </Modal>)
  return <>
    <Header title="快照管理"><Refresh onClick={source.reload}/>{writable&&<Btn onClick={()=>go("instances")}>前往实例创建快照</Btn>}</Header>
    <div className={line}>
      <Search value={q} onChange={search} placeholder="搜索快照、模板或来源实例"/>
      <Select aria-label="快照模式" value={mode} onChange={select} options={{"":"全部模式",full:"完整",filesystem:"只盘"}}/>
    </div>
    <Data source={source}>{list=><Table remember="snapshots" fixedLast rows={list.filter(r=>(!mode||(r.mode||"full")===mode)&&contains(q,r.id,r.name,r.source,r.template,r.build))} empty="暂无快照" columns={[
      ["快照名称 / ID",r=><div className="grid gap-1"><Link onClick={()=>inspect(r)}>{r.name}</Link><span className={desc}>{id(r)}</span></div>,r=>r.name],
      ["模式",r=>r.memory===false?"只盘":"完整"],["状态",r=><Status value={r.expiresAt<now()?"expired":r.status}/>],
      ["来源实例",r=><CopyText text={r.source}/>],["规格",spec],["快照大小",r=>bytes(r.size),r=>r.size],
      ["创建时间",r=>date(r.createdAt),r=>r.createdAt],["过期时间",r=>date(r.expiresAt),r=>r.expiresAt],
      writable&&["操作",r=>r.restricted||r.status!=="ready"?<Link onClick={()=>inspect(r)}>查看</Link>:controls(r,<><Link disabled={r.expiresAt<now()} onClick={()=>create(r)}>创建沙箱</Link>
        <Menu label={"更多操作 "+r.name} items={[r.expiresAt>now()&&["调整保留期",()=>renew(r)],
          ["删除",()=>remove("snapshots",r,"快照","已创建的实例和外部卷不受影响。"),"danger"]]}/></>)],
    ]}/>}</Data>
  </>
}

const mountAction=r=>r.mountBlocked?"恢复挂载":"停用挂载"
function VolumeAccess({row,close,reload}){
  const [conflict,setConflict]=useState(false)
  const title=mountAction(row),block=!row.mountBlocked
  async function save(){
    // 只提交确认时看到的版本。遇到占用或并发修改时更新列表，保留冲突原因，不自动覆盖新设置。
    try{
      return await api("volumes/"+row.id+"/access",{mountBlocked:block,expectedRevision:row.accessRevision??0},"PATCH")
    }catch(error){
      if(error.status===409){setConflict(true);reload()}
      throw error
    }
  }
  return <Editor {...{title,close,save}} width="sm" confirm={title} danger={block} disabled={conflict}
    message={block?"挂载已停用":"挂载已恢复"}>
    <p className="font-medium wrap-anywhere">{row.name}</p>
    {block?<><p>停用后无法新增挂载或恢复依赖此卷的实例。卷内数据保留，仍按容量计费。</p>
      {row.instances>0&&<p className={desc}>请先暂停所有使用此卷的实例，或逐一卸载。浅休眠仍占用卷。</p>}</>:
      <p>允许实例重新挂载此卷。此操作不会启动已暂停的实例。</p>}
  </Editor>
}

export function Volumes(){
  const {open,me,owner}=useApp()
  const source=useData("volumes",10)
  const [q,search]=useListState("q")
  const remove=useRemove()
  const edit=r=>open(close=><Editor {...{close}} title={r?"调整存储卷容量":"创建存储卷"}
    initial={r||{sizeMB:128,poolID:"",type:"local",shareable:true,readOnly:false}} confirm={r?"调整容量":"创建存储卷"}
    save={v=>r?api("volumes/"+r.id,{sizeMB:+v.sizeMB,expectedSizeMB:r.sizeMB},"PATCH"):api("volumes",{...v,sizeMB:+v.sizeMB})}>
    {(v,f)=><>
      {r?<Facts entries={{存储卷:r.name,卷类型:volumeTypes[r.type||"local"],当前容量:mb(r.sizeMB),挂载实例:r.instances}}/>:<><Text label="卷名称" {...named} {...f("name")}/><div className={section}>
        <Select label="卷类型" options={volumeTypes} {...f("type")}/>
        <PoolField f={f}/>
      </div></>}
      {r?<VolumeFields row={r} values={v} fields={f}/>:<Text label="容量（MiB）" type="number" required min="16" max="8192" {...f("sizeMB")}/>}
      {!r&&<div className={section}>
        <Toggle {...f("shareable")}>允许多沙箱同时挂载</Toggle>
        <Toggle {...f("readOnly")}>仅允许只读挂载</Toggle>
      </div>}
    </>}
  </Editor>)
  return <>
    <Header title="存储卷"><Refresh onClick={source.reload}/><Btn primary onClick={()=>edit()}><Plus/>创建存储卷</Btn></Header>
    <Search value={q} onChange={search}/>
    <Data source={source}>{list=><Table remember="volumes" rows={list.filter(r=>contains(q,r.id,r.name))} fixedLast empty="暂无存储卷" columns={[
      ["名称 / ID",resource,r=>r.name],["状态",r=>r.mountBlocked?<Status value="blocked">挂载已停用</Status>:view(r)],
      ["卷类型",r=>volumeTypes[r.type||"local"]],["容量",r=>mb(r.sizeMB),r=>r.sizeMB],["并发挂载",r=>r.shareable===false?"独占":"允许"],["权限",r=>r.readOnly?"只读":"读写"],
      ["资源池",r=>me.pools.find(p=>p.id===r.pool)?.name||r.pool],["挂载实例","instances",r=>r.instances],
      ["创建时间",r=>date(r.createdAt),r=>r.createdAt],
      ["操作",r=>controls(r,<><Link onClick={()=>edit(r)}>调整容量</Link>
        {owner&&r.status==="ready"&&<Link onClick={()=>open(close=><VolumeAccess row={r} close={close} reload={source.reload}/>)}>{mountAction(r)}</Link>}
        <Link danger onClick={()=>remove("volumes",r,"存储卷","卷内数据将被永久移除。")}>删除</Link></>)],
    ]}/>}</Data>
  </>
}
