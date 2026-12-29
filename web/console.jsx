import {displayName} from "./display"
import { SharedPreview } from "./share"
import { createRoot } from "react-dom/client"
import { useEffect, useRef, useState } from "react"
import { ApiKey, BarChart, Bell, Camera, Check, ChevronDown, Clock, Cube, DollarCircle, FileDocument,
  Folder, Globe, Grid, Home, ImageSquare, MapPin, Nodes, Pulse, Settings, ShieldCheck, Sidebar, Users, X } from "@openai/apps-sdk-ui/components/Icon"
import { Context, useApp, api, signedIn, saveSession, teamKey, ops, Btn, Text, Menu, Select, Editor, Badge, ErrorLine, desc } from "./ui"
import { Members, Mailer, Login, Setup } from "./workspace"
import { Instances } from "./instances"
import { Market, Templates, Snapshots, Volumes, Keys, Domains, Images } from "./resources"
import { Overview, Price, Monitor, History } from "./observe"
import { Accounts, Reviews } from "./quotas"
import { Billing } from "./billing"
import { Operations, Pools, Alerts, Audit } from "./admin"
import { Distribution } from "./distribution"
import { ObjectStorage } from "./s3"

const tenantViews = {
  overview: ["概览", Home, Overview],
  "instances": ["沙箱实例", Cube, Instances],
  "templates": ["沙箱模板", FileDocument, Templates],
  market: ["模板市场", Grid, Market],
  snapshots: ["快照管理", Camera, Snapshots],
  volumes: ["存储卷", Folder, Volumes],
  s3: ["对象存储", Cube, ObjectStorage],
  "image-cache": ["镜像缓存", ImageSquare, Images],
  members: ["工作区成员", Users, Members],
  "api-keys": ["API Keys", ApiKey, Keys],
  domains: ["网络管理", Globe, Domains],
  monitor: ["监控告警", Pulse, Monitor],
  "events": ["事件中心", Clock, History],
  quota: ["配额管理", ShieldCheck, Overview],
  calculator: ["价格计算器", DollarCircle, Price],
}
const adminViews = {
  overview: ["运行总览", BarChart, Operations],
  incidents: ["告警与值班", Bell, Alerts],
  sandboxes: ["沙箱排查", Cube, Instances],
  pools: ["资源池与节点", Nodes, Pools],
  distribution: ["镜像分发", ImageSquare, Distribution],
  accounts: ["租户与配额", Users, Accounts],
  reviews: ["配额审批", Check, Reviews],
  billing: ["用量对账", DollarCircle, Billing],
  audit: ["事件与审计", ShieldCheck, Audit],
  mailer:["邮件服务",Settings,Mailer],
}
const roles = { admin:"平台管理员", ops:"值班工程师", viewer:"只读观察员", reviewer:"配额审批员" }
const root = ops ? "/admin/" : "/sandbox/"
const first = ops ? "overview" : "instances"
// 旧书签只做路径迁移，资源边界始终由当前 Team 决定。
const initial = () => {
  const path=location.pathname.startsWith(root)?location.pathname.slice(root.length):""
  const key=path.replace(/^(cn-hangzhou\/)?(flash\/|container\/)?(sandbox-)?/,"")||first
  if(!ops&&key!==path)history.replaceState(null,"",root+key+location.search)
  return key
}
const ticket = new URLSearchParams(location.hash.slice(1)).get("login")
if (ticket) {
  history.replaceState(null, "", location.pathname + location.search)
  saveSession(null)
}

function visible(key,me){
  if(ops && key==="distribution")return ["admin","ops"].includes(me.role)
  if(ops)return key!=="mailer"||me.role==="admin"
  if(me.access==="owner")return true
  if(me.access==="viewer")return ["instances","overview","monitor","members","events","image-cache"].includes(key)
  return !["api-keys","quota","s3"].includes(key)
}

function Team({ current }) {
  const { open, me, switchTeam } = useApp()
  const edit = t => open(close => <Editor title={t ? "编辑工作区" : "新建工作区"} close={close} initial={{name:t?.name || "", plan:t?.plan || "performance"}}
    save={v=>api("teams"+(t?"/"+t.id:""),v,t?"PATCH":"POST")} done={result=>switchTeam(result.id)} confirm={t?"保存":"创建并切换"}>
    {(_,f)=><><Text label="工作区名称" required maxLength={48} {...f("name")}/></>}
  </Editor>)
  return <div className="px-1 mb-2">
    <Menu label="切换工作区" heading="工作区" wide align="start" items={[
      ...me.teams.map(t => [displayName(t)+(me.teams.filter(w=>w.name===t.name).length>1?" · "+t.id.slice(-6):"")+(t.role==="owner"?"":t.role==="editor"?" · 协作":" · 只读"), () => switchTeam(t.id), t.id === current.id && "selected"]),
      me.access==="owner"&&["编辑当前工作区", () => edit(current)], me.access==="owner"&&["新建工作区", () => edit(null)],
    ]}>
      <span className="h-10 px-3 flex gap-2 items-center bg-surface border border-default rounded-lg">
        <span className="truncate flex-1 text-left font-medium">{displayName(current)}</span>
        <ChevronDown className="size-4 text-secondary"/>
      </span>
    </Menu>
  </div>
}
function Navigation({ close }) {
  const { go, route, me } = useApp()
  function nav(key,[title,Icon]) {
    if(!visible(key,me))return null
    const selected = route===key
    return <a key={key} href={root+key} aria-current={selected ? "page" : undefined}
      onClick={e => {if(e.metaKey||e.ctrlKey||e.shiftKey)return;e.preventDefault();go(key);close()}}
      className={"flex items-center gap-3 rounded-lg h-10 my-0.5 px-3 " + (selected ? "bg-blue-500/10 text-info font-semibold" : "hover:bg-surface-tertiary")}>
      <Icon className="size-[18px] shrink-0"/>{title}
    </a>
  }
  const current = me.teams?.find(t=>t.id===me.team)
  return <nav aria-label={ops ? "运维导航" : "沙箱导航"} className="h-full overflow-y-auto p-3 text-sm">
    {ops ? Object.entries(adminViews).map(([k,item])=>nav(k,item)) : <>
      <Team current={current}/>
      {Object.entries(tenantViews).map(([k,item])=>
        <div key={k} className={["members","monitor"].includes(k)?"mt-2 border-t border-subtle pt-2":""}>{nav(k,item)}</div>)}
    </>}
  </nav>
}

function Language() {
  return <button type="button" className="text-sm text-secondary hover:text-default" onClick={switchLanguage}>{document.documentElement.lang==="en"?"简体中文":"English"}</button>
}
function App() {
  const [me,setMe] = useState()
  const [error,setError] = useState()
  const [connection,setConnection] = useState()
  const [entry,move] = useState(0)
  const activeTeam=useRef()
  activeTeam.current=me?.team
  const [route,setRoute] = useState(initial)
  const [params,setParams] = useState(new URLSearchParams(location.search))
  const [setup,setSetup] = useState(null)
  const [revision,bump] = useState(0)
  const [stack,setStack] = useState([])
  const [toast,setToast] = useState(null)
  const [mobile,setMobile] = useState(false)
  const [collapsed,setCollapsed] = useState(false)
  const scroll = useRef()
  const timer = useRef()
  const counter = useRef(0)
  const [title,,View] = (ops ? adminViews[route] : tenantViews[route]) || []
  const open = render => {
    // 新弹窗会遮住上一项操作，避免旧回执看起来像当前表单的结果。
    setToast(null)
    setStack(prev => prev.concat({key:++counter.current,render}))
  }
  const close = id => setStack(prev=>prev.filter(m=>m.key!==id))
  const refresh = () => bump(v=>v+1)
  function notify(message, bad = false) {
    clearTimeout(timer.current)
    setToast({message,bad})
    timer.current=setTimeout(()=>setToast(null),4000)
  }
  function rememberPosition() {
    const panel=scroll.current?.querySelector("[data-list]")
    if(!panel)return
    const position={list:panel.dataset.list,top:scroll.current.scrollTop,left:panel.scrollLeft}
    history.replaceState({...history.state,position},"")
  }
  function go(key, filters = {}) {
    rememberPosition()
    // 跨页排查时上一步的“释放成功”不能被误认成目标实例的状态。
    setToast(null)
    const q = new URLSearchParams(filters)
    history.pushState({workspace:activeTeam.current},"",root+key+(q.size ? "?"+q : ""))
    move(n=>n+1);setParams(q);setRoute(key);setMobile(false);setStack([])
    scroll.current?.scrollTo(0,0)
  }
  function openManual() {
    // 新标签页不继承控制台会话，也不向官网发送来源地址。
    window.open(docsUrl(document.documentElement.lang), "_blank", "noopener,noreferrer")
  }
  function switchTeam(id) {
    sessionStorage.setItem(teamKey,id)
    activeTeam.current=id
    setMe(undefined);setToast(null);go(first);refresh()
  }
  function exit(reason) {
    saveSession(null);setSetup(null);setStack([]);setToast(null);setError(reason);setConnection(null);setMe(null)
    history.replaceState(null,"",location.pathname)
  }
  function disconnected(error) {
    if(!signedIn()||[401,403].includes(error.status))return exit(error)
    // 连接中断时保留本标签页的会话，隐藏上次身份和资源；重连只复查身份，不重放写请求。
    setStack([]);setToast(null);setConnection(error);setMe(undefined)
  }
  async function signIn(data) {
    saveSession(data.session)
    try {
      const dataMe=await api("me")
      setMe(dataMe)
      if(dataMe.invitations?.length) go("members",{tab:"invites"})
      setError(null)
    }catch(e){disconnected(e)}
  }
  useEffect(()=>{
    const back=()=>{
      // 当前工作区由登录会话决定。旧工作区的历史链接不恢复资源 ID 或筛选值。
      if(history.state?.workspace&&history.state.workspace!==activeTeam.current){
        history.replaceState({workspace:activeTeam.current},"",location.pathname)
      }
      setToast(null);move(n=>n+1);setRoute(initial());setParams(new URLSearchParams(location.search));setStack([]);setMobile(false)
    }
    const expired=()=>exit(new Error("登录已过期，请重新进入"))
    // 刷新开始时浏览器可能已复制当前历史记录，滚动结束就保存位置。
    addEventListener("scrollend",rememberPosition,true)
    addEventListener("pagehide",rememberPosition)
    addEventListener("popstate",back)
    addEventListener("sessionExpired",expired)
    async function init(){
      if (ticket) await signIn(await api("/ops/login",{},"POST",{"X-OpenSandbox-Ticket":ticket}))
      else if (signedIn()) setMe(await api("me"))
      else setMe(null)
    }
    init().catch(disconnected)
    return ()=>{
      removeEventListener("scrollend",rememberPosition,true)
      removeEventListener("pagehide",rememberPosition)
      removeEventListener("popstate",back)
      removeEventListener("sessionExpired",expired)
    }
  },[])
  useEffect(()=>{
    if(!signedIn()||connection)return
    if(me?.team&&history.state?.workspace!==me.team){
      history.replaceState({workspace:me.team},"")
    }
    // 成员角色可能由其他浏览器修改。重新聚焦或定期复核时卸载失去权限的工具和旧数据。
    let active=true, loading=false
    async function check(){
      if(loading)return
      loading=true
      try {
        const data=await api("me")
        if(!active)return
        if(me&&me.team===data.team&&me.access!==data.access){
          setStack([])
          if(!visible(route,data))go(first)
        }
        setMe(data)
      }catch(e){
        if(active)disconnected(e)
      }finally{loading=false}
    }
    if(revision)check()
    const handle=setInterval(check,12000)
    addEventListener("focus",check)
    return ()=>{active=false;clearInterval(handle);removeEventListener("focus",check)}
  },[revision,me?.team,me?.access,me?.actor,route,connection])
  useEffect(()=>{document.title=title ? title + " · OpenSandbox" : "OpenSandbox"},[title])
  if(connection)return <div className="grid gap-4 max-w-lg mx-auto p-8 justify-items-start">
    <ErrorLine error={connection}/><Btn onClick={()=>{setConnection(null);refresh()}}>重新连接</Btn>
  </div>
  if (me===undefined) return <div className="p-8 text-sm text-secondary">正在连接…</div>
  if (!me) return <><div className="fixed top-5 right-6"><Language/></div><Login onLogin={signIn} error={error}/></>
  // 只有管理员首页引导初始化。切换焦点触发的身份刷新不能提前销毁一次性凭据。
  if(ops && me.role==="admin" && (setup===true || (setup===null && me.setupRequired && /^\/admin\/?$/.test(location.pathname))))
    return <>{!setup&&<div className="fixed top-5 right-6"><Language/></div>}<Setup pin={()=>setSetup(true)} done={()=>{setSetup(false);refresh()}}/></>
  const account = ops ? roles[me.role] : me.email?.includes("@")?me.email:displayName({id:(me.account.id||me.team).replace(/^acct-/,""),name:me.account.title})
  const ctx={me,route,params,go,revision,refresh,open,notify,switchTeam,
    owner:me.access==="owner", writable:!ops&&me.access!=="viewer",
    root:me.role==="admin", operate:["admin","ops"].includes(me.role), review:["admin","reviewer"].includes(me.role)}
  return <Context.Provider value={ctx}>
    <div className="h-dvh flex flex-col bg-surface text-default text-sm">
      <header className="flex items-center justify-between gap-3 border-b border-subtle px-3 sm:px-5 h-14 shrink-0">
        <div className="flex items-center gap-3">
          <Btn icon="切换侧栏" quiet size="sm" onClick={()=>window.matchMedia("(min-width: 1024px)").matches?setCollapsed(!collapsed):setMobile(!mobile)}><Sidebar/></Btn>
          <img alt="OpenSandbox" src="/assets/opensandbox.svg" className="size-7"/>
          <span className="font-semibold text-base whitespace-nowrap">{ops?"OpenSandbox 运维中心":"OpenSandbox"}</span>
          {me.region&&<span aria-label="地域" className="hidden md:flex items-center gap-1.5 text-secondary border-l border-subtle ml-2 pl-5">
            <MapPin className="size-4"/>{me.region}
          </span>}
        </div>
        <div className="flex items-center gap-4">
          <Language/>
          {!ops && me.account.blocked && <Badge color="warning">已限制新增</Badge>}
          {!ops&&me.invitations?.length>0&&<Btn size="sm" onClick={()=>go("members",{tab:"invites"})}>待加入 {me.invitations.length}</Btn>}
          {!ops&&<Btn quiet size="sm" onClick={openManual}><FileDocument className="size-4"/>用户手册</Btn>}
          <Menu heading={me.actor} label="账号菜单" items={[
            !ops && ["收到的邀请",()=>go("members",{tab:"invites"})],
            ["退出登录",async()=>{try{await api("/ops/login",null,"DELETE")}finally{exit(null)}},"danger"],
          ]}>
            <span className="flex items-center gap-2 px-1 py-1">
              <span className="grid place-items-center size-7 rounded-full bg-surface-tertiary font-semibold text-xs">{ops?<Settings className="size-4"/>:account.slice(0,1)}</span>
              <span className="hidden sm:inline max-w-44 truncate">{account}</span><ChevronDown className="size-4"/>
            </span>
          </Menu>
        </div>
      </header>
      <div className="flex flex-1 min-h-0">
        {!collapsed && <aside className="hidden lg:block w-56 shrink-0 bg-surface-secondary border-r border-subtle">
          <Navigation close={()=>{}}/>
        </aside>}
        {mobile && <div className="fixed inset-x-0 bottom-0 top-14 z-40 lg:hidden">
          <button type="button" aria-label="关闭导航" className="absolute inset-0 bg-black/20" onClick={()=>setMobile(false)}/>
          <aside className="relative h-full max-w-[85vw] w-64 bg-surface-secondary shadow-xl"><Navigation close={()=>setMobile(false)}/></aside>
        </div>}
        <main ref={scroll} className="min-w-0 flex-1 overflow-auto px-4 sm:px-7 lg:px-8 py-6 lg:py-8">
          <div key={[me.team,me.access,route,entry].join("|")} className="min-w-0 space-y-6 pb-8">
            {View&&visible(route,me)?<View/>:<>
              {ops&&route==="mailer"&&<p>访问邮件服务需要平台管理员权限。</p>}
              <Btn onClick={()=>go(first)}>返回首页</Btn>
            </>}
          </div>
        </main>
      </div>
      {stack.map(item=><DialogSlot key={item.key} render={item.render} close={()=>close(item.key)}/>)}
      {toast && <div role="status" className={"fixed bottom-6 left-1/2 -translate-x-1/2 flex items-center gap-2 px-4 py-2 rounded-xl text-[#fff] z-50 shadow-lg " + (toast.bad?"bg-[#b42318]":"bg-[#18191c]")}>
        {toast.bad?<X className="size-4"/>:<Check className="size-4"/>}{toast.message}
      </div>}
    </div>
  </Context.Provider>
}
function DialogSlot({ render, close }) { return render(close) }
createRoot(document.getElementById("root")).render(location.pathname==="/share"?<SharedPreview/>:<App/>)
