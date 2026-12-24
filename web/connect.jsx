import { ScopeLabel } from "./keyscope"
import { useState } from "react"
import { Check, Copy } from "@openai/apps-sdk-ui/components/Icon"
import { useApp, useData, Data, Btn, Facts, Modal, Select, Tabs, CopyText, Status, desc, line, now } from "./ui"

// 示例只插入当前网关的 origin，不拼接地址中的参数，也不接触密钥值或登录会话。
const gateway=location.origin
// 远程明文页面仍能查看示例，运行时须显式提供可信网关，避免把 API Key 发往明文地址。
const manual=location.protocol!=="https:"&&!["127.0.0.1","[::1]"].includes(location.hostname)
const address=manual?`const apiUrl = process.env.OPENSANDBOX_URL
if (!apiUrl || new URL(apiUrl).protocol !== 'https:') throw new Error('请设置 HTTPS 网关 OPENSANDBOX_URL')`:
  "const apiUrl = "+JSON.stringify(gateway)
const cliAddress=manual?"export OPENSANDBOX_URL":"export OPENSANDBOX_URL='"+gateway.replaceAll("'","'\\''")+"'"
const samples={
  js:{
    install:"env -u E2B_API_KEY npm install --prefix . --ignore-scripts --save-exact @e2b/code-interpreter@2.8.3 e2b@2.55.0",
    run:"node example.mjs",
    code:`import { Sandbox } from '@e2b/code-interpreter'

const apiKey = process.env.E2B_API_KEY
if (!apiKey) throw new Error('请设置 E2B_API_KEY')
${address}
const options = { apiKey, apiUrl, sandboxUrl: apiUrl }
const box = await Sandbox.create('base', { ...options, timeoutMs: 120_000 })
try {
  const session = await Sandbox.connect(box.sandboxId, options)
  await session.files.write('/home/user/input.txt', '42\\n')
  const result = await session.commands.run('cat input.txt > result.txt')
  console.log(result.exitCode, await session.files.read('/home/user/result.txt'))
  await session.setTimeout(180_000)
} finally {
  await box.kill()
}`
  },
  cli:{
    run:"Bash · opensandboxctl + jq",
    code:`(
  set -euo pipefail
  ${cliAddress}
  sid=$(opensandboxctl create --template base --lease-secs 120 | jq -er '.data.sandboxID')
  trap 'opensandboxctl kill "$sid"' EXIT
  opensandboxctl connect "$sid"
  opensandboxctl exec "$sid" --timeout-ms 15000 -- /bin/sh -c 'echo 42 > result.txt && cat result.txt'
  opensandboxctl renew "$sid" 180
)`
  },
  mcp:{
    install:"env -u E2B_API_KEY npm install --prefix . --ignore-scripts --save-exact @modelcontextprotocol/sdk@1.32.2",
    run:"node example.mjs",
    code:`import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'

const key = process.env.E2B_API_KEY
if (!key) throw new Error('请设置 E2B_API_KEY')
${address}
const endpoint = new URL('/mcp', apiUrl)
const transport = new StreamableHTTPClientTransport(endpoint, {
  requestInit: { headers: { Authorization: 'Bearer ' + key } }
})
const client = new Client({ name: 'quickstart', version: '1.0' })
try {
  await client.connect(transport)
  const { tools } = await client.listTools()
  console.log(tools.map(tool => tool.name))
} finally {
  await client.close()
}`
  }
}

function Snippet({label,action,value}){
  const [copied,set]=useState(false)
  const {notify}=useApp()
  async function copy(){
    try {
      await navigator.clipboard.writeText(value)
      set(true)
      setTimeout(()=>set(false),1600)
    } catch { notify("剪贴板不可用，请选中代码复制",true) }
  }
  return <div className="min-w-0 rounded-lg bg-surface-secondary">
    <div className="flex items-center justify-between px-3 py-1">
      <span className={desc}>{label}</span>
      <Btn quiet size="sm" onClick={copy} aria-label={action}>{copied?<Check/>:<Copy/>}{copied?"已复制":action}</Btn>
    </div>
    <pre aria-label={label} className="overflow-x-auto px-3 pb-3 text-xs leading-5"><code>{value}</code></pre>
  </div>
}

export const keyState=r=>!r.enabled?"disabled":(r.expiresAt&&r.expiresAt<=now())?"expired":"enabled"

export function ConnectionGuide({close,create,selected}){
  const {me,go}=useApp()
  const keys=useData("keys",12)
  const [id,choose]=useState(selected||"")
  const [tab,select]=useState("js")
  const workspace=me.teams.find(t=>t.id===me.team)
  const active=id?keys.data?.find(k=>k.id===id):(
    keys.data?.find(k=>!k.mcpTools&&!k.policy&&keyState(k)==="enabled")||keys.data?.find(k=>keyState(k)==="enabled")||keys.data?.[0]
  )
  const scoped=active?.mcpTools
  const policy=active?.policy
  // 受限密钥不展示需要新建、写文件或删除权限的完整样例，防止给已有实例带来副作用。
  const mode=scoped?"mcp":policy?"scoped":tab
  const sample=policy?policy.actions.includes("read")&&{run:"node example.mjs",code:[address,
    "const key = process.env.E2B_API_KEY","if (!key) throw new Error('请设置 E2B_API_KEY')",
    "const response = await fetch(new URL('/sandboxes', apiUrl), {",
    "  headers: { 'X-API-Key': key }, redirect: 'error'","})",
    "if (!response.ok) throw new Error('HTTP ' + response.status)",
    "console.log((await response.json()).map(box => box.sandboxID))"
  ].join("\n")}:samples[mode]
  const endpoint=mode==="mcp"?gateway+"/mcp":gateway
  const restricted=active?.mode==="allow"?"仅允许":active?.mode==="deny"?"拒绝":""
  return <Modal title="接入示例" width="lg" close={close}>
    <Data source={keys}>{list=><>
      <div className={line}>
        <span className="font-medium wrap-anywhere">{workspace.name}</span>
        {!!list.length&&<div className="min-w-0 max-w-full flex-1">
          <Select aria-label="查看密钥权限" value={active?.id||""} onChange={choose}
            options={[...(!active?[["","请选择其他 API Key"]]:[]),...list.map(k=>[k.id,k.description+" · "+k.masked])]}/>
        </div>}
        {active&&<Status value={keyState(active)}/>}
        {!list.length&&<Btn size="sm" primary onClick={()=>{close();create?create():go("api-keys")}}>{create?"创建 API Key":"管理 API Keys"}</Btn>}
      </div>
      <Facts entries={{
        权限:policy?<ScopeLabel row={active}/>:active?(scoped?"仅 MCP · "+scoped.join("、"):"沙箱读写、命令执行和 MCP")+(active.allowSecrets?" · 可使用密文":" · 不可使用密文"):"使用当前工作区的 API Key",
        来源:active&&(restricted||active.vpc)?[restricted&&restricted+" "+active.cidrs.join("、"),active.vpc].filter(Boolean).join(" · "):undefined,
        [mode==="mcp"?"MCP 地址":"管理与数据地址"]:<CopyText code text={endpoint}/>
      }}/>
      <Tabs value={mode} onChange={select} options={policy?{scoped:"指定权限"}:scoped?{mcp:"MCP"}:{js:"E2B JS",cli:"Rust CLI",mcp:"MCP"}}/>
      {manual&&<p role="alert">当前地址使用明文 HTTP，请将受信任的 HTTPS 网关设为 <code>OPENSANDBOX_URL</code>。</p>}
      {sample?<div className="space-y-2 text-sm">
        <p>运行前将 API Key 注入环境变量 <code>E2B_API_KEY</code>。{mode!=="cli"&&"使用 Node.js 22 或更新版本。"}</p>
        {(manual||location.protocol==="https:")&&<p className={desc}>使用私有证书时，将根证书路径设为 <code>{mode==="cli"?"OPENSANDBOX_CA_CERT":"NODE_EXTRA_CA_CERTS"}</code>。</p>}
        {sample.install&&<Snippet key={mode+"-deps"} label="安装依赖" action="复制安装命令" value={sample.install}/>}
        <Snippet key={mode} label={sample.run} action="复制示例" value={sample.code}/>
      </div>:<p>该密钥未获实例查询权限。请使用已授权的实例和操作。</p>}
    </>}</Data>
  </Modal>
}
