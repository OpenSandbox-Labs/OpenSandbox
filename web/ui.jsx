import errors from "./errors.en.json"
import { createContext, useContext, useEffect, useId, useLayoutEffect, useRef, useState } from "react"
import { Button } from "@openai/apps-sdk-ui/components/Button"
import { Checkbox } from "@openai/apps-sdk-ui/components/Checkbox"
import { Badge } from "@openai/apps-sdk-ui/components/Badge"
import { Input } from "@openai/apps-sdk-ui/components/Input"
import { Textarea } from "@openai/apps-sdk-ui/components/Textarea"
import { ArrowRotateCw, Check, ChevronDown, ChevronLeft, ChevronRight, Copy, Cube, DotsHorizontal, MagnifyingGlassSearch, X } from "@openai/apps-sdk-ui/components/Icon"
export { Button, Badge, Input, Textarea }

export const ops = location.pathname === "/admin" || location.pathname.startsWith("/admin/")
const prefix = ops ? "/admin/api/" : "/console/"
const authKey = ops ? "opensandbox.operations" : "opensandbox.tenant"
export const Context = createContext(null)
export const useApp = () => useContext(Context)
export const teamKey = "opensandbox.team"
export function saveSession(value) {
  if (!ops) sessionStorage.removeItem(teamKey)
  if (value) sessionStorage.setItem(authKey, value)
  else sessionStorage.removeItem(authKey)
}
export function signedIn() { return Boolean(sessionStorage.getItem(authKey)) }

// 请求失败和后台预热失败都返回服务错误。不要翻译租户内容、用户输入和命令输出。
export const serviceError = message => document.documentElement.lang==="en" && /[一-龥]/u.test(message) ? errors[message] : message

// 会话仅在本标签页持有。操作员与租户用不同的会话键，任何角色的授权都由服务端裁决。
export async function api(path, body, method = body == null ? "GET" : "POST", headers = {}, signal) {
  const session = sessionStorage.getItem(authKey)
  const team = !ops && sessionStorage.getItem(teamKey)
  const binary = body instanceof Blob
  const res = await fetch(path.startsWith("/") ? path : prefix + path, {
    method, signal, cache: "no-store",
    headers: { "Content-Type": binary ? "application/octet-stream" : "application/json", ...(session && { "X-OpenSandbox-Session": session }),
      ...(team && { "X-OpenSandbox-Team": team }), ...headers },
    body: body == null ? undefined : binary ? body : JSON.stringify(body),
  }).catch(()=>{
    if(method==="GET")throw new Error("无法连接网关，请检查网络后重试")
    throw new Error(headers["Idempotency-Key"]?"未收到操作结果，可在此处用相同参数重试":"未收到操作结果，请先刷新核实")
  })
  // 授权下载保留 ETag 和范围头，分段读取时可阻止拼接不同版本的文件。
  const download=res.ok&&res.headers.get("content-type")==="application/octet-stream"
  const raw=download?"":await res.text()
  // 旧工作区迟到的 401 不能让新会话退出，旧操作成功也不能在新工作区打开详情。
  if(session&&(session!==sessionStorage.getItem(authKey)||(!ops&&team!==sessionStorage.getItem(teamKey)))) {
    throw new Error("会话或工作区已切换")
  }
  if(download)return res
  let data
  try { data=raw?JSON.parse(raw):null }
  catch { if(res.ok) throw new Error("网关返回的数据格式异常") }
  if (res.status === 401 && session && session === sessionStorage.getItem(authKey)) {
    saveSession(null)
    dispatchEvent(new Event("sessionExpired"))
  }
  if (!ops && res.status===404 && data?.reason==="workspace" && team && sessionStorage.getItem(teamKey)===team) {
    sessionStorage.removeItem(teamKey)
    location.replace("/sandbox/instances")
  }
  if (!res.ok) {
    const detail = serviceError(data?.message)
    const e = new Error(detail || "请求失败，HTTP " + res.status)
    e.requestID = res.headers.get("x-request-id")
    e.status = res.status
    throw e
  }
  return data
}

// 仅保存显式指定的列表状态，检索词不写入 URL。刷新或返回当前记录时恢复，表单、密钥和结果均不落盘。
export function useListState(field, initial="") {
  const {me,route}=useApp()
  const scope=[route,me.team,me.access||me.role].join("/")
  const [value,set]=useState(()=>{
    const stored=history.state?.list
    return field&&stored?.scope===scope&&Object.hasOwn(stored,field)?stored[field]:initial
  })
  function change(next) {
    set(next)
    if(!field)return
    const stored=history.state?.list
    const list={...(stored?.scope===scope&&stored),scope,[field]:next}
    history.replaceState({...history.state,list,position:null},"")
  }
  return [value,change]
}

export function useData(path, seconds = 0) {
  const { revision } = useApp()
  const [result, setResult] = useState({})
  const [count, setCount] = useState(0)
  useEffect(() => {
    if (!path) return
    let active = true, timer
    async function query() {
      try {
        const data = await api(path)
        if (active) setResult({ path, data, time: new Date() })
      } catch (error) {
        // 请求失败时卸载旧行及其操作，重试只重新读取资源。
        if (active) setResult({path,error})
      }
      if (active && seconds) timer = setTimeout(query, seconds * 1000)
    }
    query()
    return () => { active = false; clearTimeout(timer) }
  }, [path, revision, count, seconds])
  return { ...(path && path === result.path && result), reload: () => setCount(x => x + 1) }
}

export const now = () => Date.now() / 1000
export const fmt = (v, decimals = 1) => v == null || !Number.isFinite(+v) ? "—" : Number(v).toLocaleString(document.documentElement.lang, { maximumFractionDigits: decimals })
export const pct = v => v == null ? "—" : fmt(v * 100) + "%"
export const mb = v => v == null ? "—" : v >= 1024 ? fmt(v / 1024, 2) + " GiB" : fmt(v) + " MiB"
export const bytes = v => v == null ? "—" : v < 1024 ? v + " B" : v < 1048576 ? fmt(v / 1024) + " KiB" : mb(v / 1048576)
export function date(v, short = false) {
  if (!v) return "—"
  const d = new Date(typeof v === "number" ? v * 1000 : v)
  if (!Number.isFinite(+d)) return "—"
  const z = n => String(n).padStart(2, "0")
  return (short ? "" : d.getFullYear() + "-") + z(d.getMonth() + 1) + "-" + z(d.getDate()) + " " + z(d.getHours()) + ":" + z(d.getMinutes()) + (short ? "" : ":" + z(d.getSeconds()))
}
export function duration(v) {
  if (v == null) return "—"
  if (v < 60) return fmt(v) + " 秒"
  const m = Math.floor(v / 60)
  return m < 60 ? m + " 分 " + Math.floor(v % 60) + " 秒" : Math.floor(m / 60) + " 小时 " + (m % 60) + " 分"
}
export const contains = (q, ...values) => !q.trim() || values.some(v => String(v ?? "").toLowerCase().includes(q.trim().toLowerCase()))
export const desc = "text-xs font-normal text-secondary"
export const line = "flex flex-wrap items-center gap-2"
export const section = "grid gap-4 sm:grid-cols-2"
export const query = obj => new URLSearchParams(Object.entries(obj).filter(([,v]) => v != null && v !== "")).toString()
export const pairs = list => Object.fromEntries((list || []).map(v => [v.id, v.name || v.title || v.id]))
export function blobSave(name, body, type = "application/octet-stream") {
  const url = URL.createObjectURL(new Blob([body], { type }))
  const a = document.createElement("a")
  a.href = url; a.download = name; a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

export function Btn({ primary, danger, quiet, icon, children, ...props }) {
  return <Button type="button" size="lg" pill={false} color={danger ? "danger" : primary ? "primary" : "secondary"} variant={quiet ? "ghost" : (primary || danger) ? "solid" : "outline"} uniform={!!icon} aria-label={icon} title={icon} {...props}>{children}</Button>
}
export function Link({ children, danger, ...props }) {
  return <button type="button" className={"font-medium text-left cursor-pointer hover:underline focus-visible:underline disabled:cursor-default disabled:opacity-40 " + (danger ? "text-danger" : "text-info")} {...props}>{children}</button>
}
export function Refresh({ onClick }) {
  return <Btn icon="刷新" onClick={onClick}><ArrowRotateCw /></Btn>
}
export function CopyText({ text, label, code, compact = false }) {
  const [done, setDone] = useState(false)
  const { notify } = useApp()||{}
  if (!text) return "—"
  async function copy() {
    try {
      await navigator.clipboard.writeText(String(text))
      setDone(true); setTimeout(() => setDone(false), 1500)
    } catch { notify?.("未获得剪贴板权限，请手动复制", true) }
  }
  return <span className="inline-flex max-w-full items-center gap-1 align-middle">
    {!compact && <span title={String(text)} className={"select-all break-all whitespace-normal " + (code ? "font-mono text-xs" : "")}>{label || text}</span>}
    <Btn size="xs" icon={"复制" + (compact ? "内容" : label || text)} quiet onClick={copy} type="button">{done ? <Check/> : <Copy/>}</Btn>
  </span>
}
const states = {
  light:"浅休眠", copying:"保存快照中", warm:"已预热", creating:"创建中",
  running: "运行中", paused: "已暂停", starting: "创建中", resuming: "恢复中", pausing: "暂停中", resizing: "变配中", deleting: "释放中", deleted: "已释放",
  failed: "失败", ready: "就绪", building: "构建中", error: "异常", enabled: "已启用", disabled: "已停用", draining: "排空中",
  pending: "待审批", approved: "已通过", partial: "部分通过", rejected: "已驳回", withdrawn: "已撤回", open: "告警中", acknowledged: "已认领", ack: "已认领", resolved: "已恢复",
  interrupted: "中断待处理", muted: "已静默", unknown:"结果未知", offline: "离线", online: "在线", active: "可用", idle: "空闲", unavailable: "不可用", connected: "已连接", disconnected: "未连接",
  warning: "警告", critical: "严重", normal: "正常", blocked: "限制新增", up: "正常", down: "异常", success: "成功", succeeded: "成功", expired: "已过期",
}
export const stateName = v => states[v] || v || "未知"
export function Status({ value, children }) {
  const color = "running ready enabled approved resolved online active connected up normal success succeeded".split(" ").includes(value) ? "success"
    : "error failed interrupted rejected offline critical open down disconnected unavailable expired".split(" ").includes(value) ? "danger"
    : "light paused pending blocked draining warning partial acknowledged ack".split(" ").includes(value) ? "warning"
    : "starting pausing resuming resizing building copying".split(" ").includes(value) ? "info" : "secondary"
  return <Badge size="md" color={color}>{children || stateName(value)}</Badge>
}

export function ErrorLine({ error }) {
  return error && <div role="alert" className="rounded-lg bg-danger-surface px-3 py-2.5 text-sm text-danger break-words">
    {error.message || String(error)}
    {error.requestID && <div className={desc}>请求 <CopyText text={error.requestID} /></div>}
  </div>
}
export function Data({ source, children }) {
  return <>
    {!source.error && source.data == null && <p aria-live="polite" className="py-10 text-center text-secondary">正在加载…</p>}
    {source.error && <div className="grid gap-3 justify-items-start"><ErrorLine error={source.error}/>
      {source.reload&&<Btn size="sm" onClick={source.reload}>重试</Btn>}</div>}
    {source.data != null && children(source.data)}
  </>
}
export function Header({ title, children, hint }) {
  return <div className="flex flex-wrap items-center justify-between gap-3">
    <div className="flex flex-wrap items-baseline gap-3"><h1 className="text-2xl font-semibold tracking-tight">{title}</h1>{hint && <span className={desc}>{hint}</span>}</div>
    <div className={line}>{children}</div>
  </div>
}
export function Text({ label, hint, wide, multiline, type = "text", value, onChange, ...props }) {
  const Widget = multiline ? Textarea : Input
  return <label className={"grid min-w-0 content-start gap-1.5 text-sm " + (wide ? "sm:col-span-2" : "")}>
    {label && <span className="font-medium">{label}</span>}
    <Widget size="lg" {...(multiline ? {rows: multiline, autoResize: false} : {type})} value={value ?? ""} onChange={e => onChange(e.target.value)} {...props}/>
    {hint && <span className={desc}>{hint}</span>}
  </label>
}
export function Select({ label, value, onChange, options, hint, wide, ...props }) {
  const optionsList = Array.isArray(options) ? options : Object.entries(options)
  return <label className={"grid min-w-0 content-start gap-1.5 text-sm " + (wide ? "sm:col-span-2" : "")}>
    {label && <span className="font-medium">{label}</span>}
    <span className="relative flex items-center min-w-0">
      <select className="h-9 min-w-0 w-full appearance-none rounded-lg bg-surface border border-default pl-3 pr-8 text-sm cursor-pointer hover:border-strong focus-visible:outline-info disabled:opacity-60"
        value={value ?? ""} onChange={e => onChange(e.target.value)} {...props}>
        {optionsList.map(item => {
          const [key, title, disabled] = Array.isArray(item) ? item : [item, item]
          return <option value={key} key={key} disabled={disabled}>{title}</option>
        })}
      </select>
      <ChevronDown className="absolute right-2 size-4 text-secondary pointer-events-none"/>
    </span>
    {hint && <span className={desc}>{hint}</span>}
  </label>
}
export function Toggle({ value, onChange, children, disabled }) {
  return <Checkbox label={children} checked={!!value} disabled={disabled} onCheckedChange={onChange}/>
}
export function Search({ value, onChange, placeholder = "搜索名称或 ID" }) {
  return <div className="min-w-0 w-full sm:w-64">
    <Input size="lg" type="search" aria-label={placeholder} startAdornment={<MagnifyingGlassSearch/>} placeholder={placeholder} value={value} onChange={e => onChange(e.target.value)} />
  </div>
}
export function Tabs({ value, onChange, options }) {
  return <div className="flex shrink-0 gap-6 overflow-x-auto border-b border-subtle" aria-label="视图">
    {Object.entries(options).map(([id,label]) => <button key={id} type="button" aria-pressed={id === value} className={"cursor-pointer whitespace-nowrap border-b-2 pb-3 font-medium " + (id === value ? "text-info border-current" : "border-transparent text-secondary hover:text-default")} onClick={() => onChange(id)}>{label}</button>)}
  </div>
}
export function Facts({ entries }) {
  return <dl className="grid grid-cols-[max-content_1fr] gap-x-5 gap-y-2.5 text-sm items-baseline">
    {Object.entries(entries).filter(([,v]) => v !== undefined).map(([label,v]) => <div key={label} className="contents"><dt className="text-secondary">{label}</dt><dd className="min-w-0 whitespace-pre-wrap wrap-anywhere">{v ?? "—"}</dd></div>)}
  </dl>
}

export function Empty({ children = "暂无数据", action }) {
  return <div className="flex flex-col items-center gap-3 py-16 text-secondary">
    <Cube className="size-9 text-tertiary"/><div>{children}</div>{action}
  </div>
}
export function Table({ rows, columns, empty, rowKey, size = 12, fixedLast = false, remember }) {
  const [page, setPage] = useListState(remember&&remember+".page",0)
  const [limit, setLimit] = useListState(remember&&remember+".limit",size)
  const [sort, setSort] = useListState(remember&&remember+".sort",null)
  const panel=useRef()
  // 表格数据到达后才有足够的滚动高度；窄屏横向位置也随当前列表恢复。
  useLayoutEffect(()=>{
    const saved=history.state?.position
    if(!remember||saved?.list!==remember)return
    panel.current.scrollLeft=saved.left
    panel.current.closest("main")?.scrollTo(0,saved.top)
  },[remember])
  const pages = Math.max(1, Math.ceil(rows.length / limit))
  const current = Math.min(pages - 1, page)
  const cols = columns.filter(Boolean)
  const orderBy = sort && cols[sort.col]?.[2]
  const data = orderBy ? [...rows].sort((a,b) => {
    const x = orderBy(a), y = orderBy(b)
    return sort.dir * (typeof x === "number" ? x - y : String(x).localeCompare(String(y), document.documentElement.lang, {numeric: true}))
  }) : rows
  const sticky = i => fixedLast && i === cols.length - 1 ? " md:sticky md:right-0 md:bg-surface" : ""
  return <div className="min-w-0">
    <div ref={panel} data-list={remember||undefined} className="max-w-full overflow-x-auto">
      <table className="w-full text-left text-sm whitespace-nowrap tabular-nums">
        <thead className="text-secondary"><tr>
          {cols.map(([name,,sortBy],i) => <th scope="col" key={i} className={"py-3 px-3 text-xs font-medium border-b border-subtle bg-surface-secondary " + sticky(i)}>
            {sortBy ? <button type="button" className="cursor-pointer" onClick={() => {setPage(0);setSort({col:i,dir:sort?.col === i ? -sort.dir : 1})}}>
              {name} {sort?.col === i ? sort.dir > 0 ? "↑" : "↓" : "↕"}
            </button> : name}
          </th>)}
        </tr></thead>
        <tbody>
          {data.slice(current*limit, (current+1)*limit).map((r,n) => <tr key={rowKey ? rowKey(r) : r.id ?? r.seq ?? r.sandboxID ?? r.rid ?? n} className="group hover:bg-surface-secondary">
            {cols.map(([,render],i) => <td key={i} className={"px-3 py-3.5 border-b border-subtle group-hover:bg-surface-secondary " + sticky(i)}>{typeof render === "function" ? render(r) : r[render] ?? "—"}</td>)}
          </tr>)}
        </tbody>
      </table>
    </div>
    {!rows.length && <Empty>{empty}</Empty>}
    {rows.length > 0 && <div className="mt-4 flex items-center justify-end gap-3 text-xs text-secondary">
      <span>共 {rows.length} 条</span>
      {rows.length > size && <>
        <Select value={limit} onChange={v => {setLimit(Number(v));setPage(0)}} aria-label="每页条数" options={[size, size * 2, size * 5].map(n => [n, n + " 条 / 页"])}/>
        <Btn icon="上一页" size="sm" quiet disabled={!current} onClick={() => setPage(current - 1)}><ChevronLeft/></Btn>
        {current+1} / {pages}
        <Btn icon="下一页" size="sm" quiet disabled={current+1>=pages} onClick={() => setPage(current + 1)}><ChevronRight/></Btn>
      </>}
    </div>}
  </div>
}

// 浏览器顶层弹出层不会被滚动表格裁剪，窄屏下靠近视口边缘时可反向展开。
export function Menu({ items, label = "更多操作", children, align = "end", wide, heading }) {
  const ref = useRef(null)
  const trigger = useRef(null)
  const id = useId()
  function show() {
    const el = ref.current
    if (el.matches(":popover-open")) { el.hidePopover(); return }
    el.showPopover()
    const rect=trigger.current.getBoundingClientRect()
    const height = el.offsetHeight
    el.style.left = Math.max(8,Math.min(innerWidth - el.offsetWidth - 8, align === "end" ? rect.right - el.offsetWidth : rect.left)) + "px"
    el.style.top = Math.max(8, rect.bottom + 6 + height < innerHeight - 8 ? rect.bottom+6 : rect.top - height - 6) + "px"
    el.querySelector("button:not(:disabled)")?.focus({preventScroll:true})
  }
  function keydown(e) {
    if (e.key === "Escape") {e.stopPropagation();e.preventDefault();ref.current.hidePopover();trigger.current.focus()}
    if (["ArrowDown","ArrowUp"].includes(e.key)) {
      e.preventDefault()
      const btns = [...ref.current.querySelectorAll("button:not(:disabled)")]
      btns[(btns.indexOf(document.activeElement) + (e.key === "ArrowDown" ? 1 : -1) + btns.length) % btns.length]?.focus()
    }
  }
  return <>
    <button type="button" ref={trigger} aria-label={label} aria-controls={id} aria-haspopup="menu" onClick={show}
      className={"cursor-pointer rounded-lg hover:bg-surface-tertiary " + (wide ? "w-full" : "inline-flex items-center align-middle")}>
      {children || <DotsHorizontal className="size-7 p-1"/>}
    </button>
    <div ref={ref} role="menu" id={id} popover="auto" aria-label={label} onKeyDown={keydown}
      className="fixed m-0 inset-auto max-h-[70dvh] max-w-[95vw] min-w-40 overflow-y-auto rounded-xl border border-subtle p-1.5 bg-surface text-default shadow-lg">
      {heading && <div className="px-3 py-2 text-xs text-secondary">{heading}</div>}
      {items.filter(Boolean).map(([name,click,kind],i) => <button key={i} role="menuitem" type="button"
        className={"flex items-center gap-2 w-full px-3 py-2 rounded-md text-left text-sm cursor-pointer hover:bg-surface-secondary focus-visible:bg-surface-secondary " +
          (kind === "danger" ? "text-danger" : kind === "selected" ? "text-info" : "")}
        onClick={() => {ref.current.hidePopover();trigger.current.focus({preventScroll:true});click()}}>
          {name}{kind === "selected" && <Check className="ml-auto size-4"/>}
      </button>)}
    </div>
  </>
}

export function Modal({ title, children, close, width = "md", footer, busy, submit, error }) {
  const dialog = useRef(null)
  const head = useId()
  const size = {sm:"max-w-md",md:"max-w-xl",lg:"max-w-3xl",xl:"max-w-5xl",full:"max-w-7xl"}[width]
  useEffect(() => {
    const from = document.activeElement
    const d = dialog.current
    d.showModal()
    return () => {d.close();from?.focus?.({preventScroll:true})}
  }, [])
  const Body = submit ? "form" : "div"
  return <dialog ref={dialog} aria-labelledby={head} onCancel={e => {e.preventDefault();if (!busy) close()}}
    className={"m-auto rounded-2xl bg-surface text-default p-0 shadow-xl backdrop:bg-black/30 w-[calc(100vw-24px)] max-h-[94dvh] " + size}>
    <Body onSubmit={submit} className="flex max-h-[94dvh] flex-col text-sm">
      <div className="flex items-center justify-between gap-4 px-5 py-4 sm:px-6">
        <h2 id={head} className="text-lg font-semibold truncate">{title}</h2>
        <Btn type="button" icon="关闭" size="sm" quiet disabled={busy} onClick={close}><X/></Btn>
      </div>
      <div className="min-h-0 space-y-5 px-5 py-1 pb-5 sm:px-6 overflow-auto overscroll-contain">{children}</div>
      {error && <div className="px-5 pb-2 sm:px-6"><ErrorLine error={error}/></div>}
      {footer && <div className="flex flex-wrap justify-end items-center gap-2 border-t border-subtle px-5 py-4 sm:px-6">{footer}</div>}
    </Body>
  </dialog>
}

// 弹窗内部维护草稿，后台刷新不覆盖输入。请求失败保留原位，成功才刷新并恢复触发点的焦点。
export function Editor({ title, close, initial = {}, children, save, done, width, confirm = "确定", danger, message, disabled }) {
  const { refresh, notify } = useApp()
  const [v, set] = useState(initial)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState()
  const patch = obj => set(v => ({...v, ...obj}))
  const field = key => ({ value: v[key] ?? "", onChange: x => patch({[key]: x}) })
  const valid = !busy && !(typeof disabled === "function" ? disabled(v) : disabled)
  async function submit(e) {
    e.preventDefault()
    if (!valid) return
    setBusy(true);setError(null)
    try {
      const result = await save(v)
      close()
      refresh()
      if (message !== false) notify(message || "操作成功")
      done?.(result, v)
    } catch (err) {setBusy(false);setError(err)}
  }
  return <Modal {...{title, close, width, busy, submit, error}} footer={<>
    <Btn type="button" disabled={busy} onClick={close}>取消</Btn>
    <Btn type="submit" primary danger={danger} disabled={!valid} loading={busy}>{confirm}</Btn>
  </>}>{typeof children === "function" ? children(v, field, patch, busy) : children}</Modal>
}
export function Reason(props) {
  return <Text label="操作原因" multiline={2} placeholder="填写原因或工单编号" required maxLength={300} wide {...props}/>
}
export function useRemove() {
  const { open } = useApp()
  return (kind, row, label, hint) => open(close => <Editor {...{close}} title={"删除" + label} width="sm" confirm="删除" danger
    save={() => api(kind + "/" + row.id, null, "DELETE")} message={label + "已删除"}>
    <p>确定删除 {row.name || row.description || row.id}？{hint || "删除后无法恢复。"}</p>
  </Editor>)
}
export function Secret({ title, value, login, close }) {
  return <Modal {...{title,close}} width="sm" footer={<Btn primary onClick={close}>已保存</Btn>}>
    {login && <Facts entries={{登录账号: login}}/>}
    <p>请立即复制并妥善保存。关闭后无法再次查看。</p>
    <div className="p-3 rounded-lg bg-surface-secondary"><CopyText text={value} code/></div>
  </Modal>
}
export function JsonBlock({ value }) {
  return <pre className="max-h-80 rounded-xl p-3 text-xs bg-surface-secondary whitespace-pre-wrap wrap-anywhere overflow-auto font-mono">{JSON.stringify(value,null,2)}</pre>
}
export function Meter({ used, total, percentOnly, threshold = .85, label, unit = "", format = fmt }) {
  const rate = total > 0 && used != null ? used / total : null
  return <div className="min-w-28 flex-1 space-y-1.5 text-xs tabular-nums">
    <div className="flex justify-between items-center gap-3 whitespace-nowrap">
      {label && <span className="text-secondary">{label}</span>}
      {!percentOnly&&<span>{format(used)} / {format(total)} {unit}</span>}{rate != null && <span className={percentOnly?"":desc}>{pct(rate)}</span>}
    </div>
    <div className="h-1.5 overflow-hidden rounded-full bg-surface-tertiary" role="meter" aria-label={label || "用量"} aria-valuenow={rate == null ? undefined : Math.round(rate * 100)}>
      {rate != null && <div className={"h-full rounded-full " + (rate >= threshold ? "bg-amber-500" : "bg-blue-500")} style={{width: Math.min(100, 100 * rate) + "%"}}/>}
    </div>
  </div>
}
export function Stats({ entries }) {
  return <dl className="grid grid-cols-2 gap-5 border-y border-subtle py-5 lg:flex lg:flex-wrap lg:gap-x-10">
    {Object.entries(entries).map(([k,v]) => <div key={k} className="min-w-0 flex-1">
      <dt className="text-secondary text-sm">{k}</dt>
      <dd className="text-2xl font-medium mt-1.5 tabular-nums">{v ?? "—"}</dd>
    </div>)}
  </dl>
}
