import {api, useApp, useData, Editor, Secret, Select, Text, Toggle, ErrorLine, desc} from "./ui"

const actions={read:"查看元数据",execute:"执行命令和代码",files:"读写文件",lifecycle:"管理生命周期",snapshots:"管理快照",preview:"预览端口",egress:"对象存储出站"}

export function scopeFields(p) {
  return {
    scope:p?.sandboxID?"sandbox":p?.templateID?"template":p?"workspace":"full",
    sandboxID:p?.sandboxID,templateID:p?.templateID,actions:p?.actions||["read"],
    previewPorts:p?.previewPorts?.join(", ")||"",
  }
}
export function keyPolicy(v,ports) {
  if(v.scope==="full")return {allowSecrets:!!v.allowSecrets}
  if(!v.actions.length)throw new Error("请选择至少一项权限")
  const policy={actions:v.actions}
  if(v.scope==="sandbox"||v.scope==="template"){
    const field=v.scope+"ID"
    if(!v[field])throw new Error("请选择资源")
    policy[field]=v[field]
  }
  if(v.actions.includes("preview"))policy.previewPorts=ports(v.previewPorts).allowedPorts
  return {policy,allowSecrets:false}
}

export function ScopeForm({v,f,patch}){
  const sandboxes=useData(v.scope==="sandbox"?"sandboxes":null)
  const templates=useData(v.scope==="template"?"templates":null)
  const market=useData(v.scope==="template"?"market":null)
  const boxes=(sandboxes.data||[]).filter(s=>!s.trial)
  const choices=[...(market.data||[]),...(templates.data||[])].filter(t=>t.status==="ready")
  // 编辑时先展示已经授权的 ID。异步目录加载中或资源已释放都不能把范围显示成空选项。
  const selected=(id,options)=>id&&!options.some(([key])=>key===id)?[[id,id],...options]:options
  const toggle=(action,on)=>patch({actions:on?[...v.actions,action]:v.actions.filter(k=>k!==action)})
  return <>
    <Select label="权限范围" {...f("scope")} options={[
      ["full","完整权限",!!v.policy],["workspace","工作区内指定权限"],["sandbox","指定沙箱"],["template","指定模板"],
    ]}/>
    <ErrorLine error={sandboxes.error||templates.error||market.error}/>
    {v.scope==="sandbox"&&<Select label="沙箱" required {...f("sandboxID")} options={[
      ["","选择沙箱"],...selected(v.sandboxID,boxes.map(s=>[s.sandboxID,s.metadata?.name?s.metadata.name+" · "+s.sandboxID:s.sandboxID])),
    ]}/>}
    {v.scope==="template"&&<Select label="模板" required {...f("templateID")} options={[
      ["","选择模板"],...selected(v.templateID,choices.map(t=>[t.id,t.title||t.name])),
    ]}/>}
    {v.scope==="full"?<Toggle {...f("allowSecrets")}>允许使用工作区密文和受保护的实例</Toggle>:<>
      <div className="grid grid-cols-2 gap-3">{Object.entries(actions).map(([action,label])=>
        <Toggle key={action} value={v.actions.includes(action)} onChange={on=>toggle(action,on)}>{label}</Toggle>)}</div>
      {v.actions.includes("preview")&&<Text label="预览端口" required placeholder="如 8000, 8080" {...f("previewPorts")}/>}
    </>}
  </>
}
export function ScopeLabel({row}) {
  const p=row.policy
  if(!p)return row.mcpTools?"MCP 工具":"完整权限"
  return <div className="grid gap-1">
    <span>{p.sandboxID||p.templateID||"工作区"}</span>
    <span className={desc+" max-w-56 whitespace-normal"}>{p.actions.map(k=>k==="preview"?"预览 "+p.previewPorts.join(", "):actions[k]).join("、")}</span>
  </div>
}

export function DebugKey({sid,close}) {
  const {open}=useApp()
  return <Editor title="临时调试" initial={{seconds:"900"}} close={close} confirm="签发" message={false}
    save={v=>api("sandboxes/"+sid+"/debug-key",{seconds:+v.seconds})}
    done={r=>open(end=><Secret title="保存调试密钥" value={r.secret} close={end}/>)}>
    {(_,f)=><>
      <p>允许在 <code>{sid}</code> 执行命令和读写文件。可在 API Keys 随时撤销。</p>
      <Select label="有效期" {...f("seconds")} options={{300:"5 分钟",900:"15 分钟",1800:"30 分钟",3600:"1 小时"}}/>
    </>}
  </Editor>
}
