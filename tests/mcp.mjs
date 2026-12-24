// 两台真实 API、gVisor 和官方 MCP 客户端。只能使用 accept.sh 的隔离资源。
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { randomUUID } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { assert, client, request, root, until } from './runtime.mjs'

const ns = process.env.OPENSANDBOX_NAMESPACE
const port = process.env.OPENSANDBOX_SECOND_PORT
assert.match(ns, /^opensandbox_test_[a-f0-9]+$/)
assert.match(port, /^\d+$/)
const second = 'http://127.0.0.1:' + port
const ready = await fetch(second + '/readyz', {redirect:'error'}).then(r => r.json())
assert.ok(ready.instance === readFileSync(process.env.OPENSANDBOX_STATE+'/runs/'+ns+'/api-'+port+'.instance','utf8').trim())

const demo = await client()
const other = await client('other')
const admin = await client('admin')
const key = demo.opts.apiKey
const version = '2025-11-25'
const secret = randomUUID()
const skip = [key, other.opts.apiKey, demo.login['x-opensandbox-session'], secret, 'envdAccessToken', 'trafficAccessToken', '_cfg']
const clients = new Set()
const boxes = new Set()
const snapshots = new Set()
const keys = new Set()
function clean(data) {
  const text = JSON.stringify(data)
  assert.ok(skip.every(token => !text.includes(token)), '响应或审计中出现凭据')
}
async function connect(transport) {
  const actor = new Client({name:'opensandbox-test', version:'1.0.0'})
  clients.add(actor)
  await actor.connect(transport)
  assert.equal(actor.getServerVersion().name, 'opensandbox')
  assert.ok(actor.getServerCapabilities().tools)
  assert.deepEqual(await actor.ping(), {})
  return actor
}
async function http(url = root, apiKey = key) {
  const transport = new StreamableHTTPClientTransport(new URL(url+'/mcp'), {
    requestInit:{headers:{authorization:'Bearer '+apiKey}}
  })
  const actor = await connect(transport)
  assert.equal(transport.protocolVersion, version)
  assert.equal(transport.sessionId, undefined)
  return actor
}
async function call(actor, name, args = {}, reason = null) {
  const response = await actor.callTool({name, arguments:args})
  clean(response)
  const out = response.structuredContent
  assert.ok(out?.requestID && response.content[0].text)
  if (reason === '*') return out
  assert.equal(response.isError, !!reason, name+' '+(out.error?.reason || '')+' '+(out.error?.message || ''))
  if (reason) assert.equal(out.error.reason, reason, name)
  return out
}
async function raw(body, status, extra = {}, method = 'POST') {
  const r = await fetch(root+'/mcp', {
    method, redirect:'error',
    headers:{'content-type':'application/json',accept:'application/json, text/event-stream','mcp-protocol-version':version,'x-api-key':key,...extra},
    body:method==='GET'?undefined:typeof body==='string'?body:JSON.stringify(body)
  })
  assert.equal(r.status,status)
  const data = await r.text()
  if (status === 202) assert.equal(data,'')
  if (status === 405) assert.equal(r.headers.get('allow'),'POST')
  clean(data)
  return data ? JSON.parse(data) : null
}
async function scoped(tools) {
  const item=await demo.ui('keys',{description:'MCP test',mcpTools:tools})
  keys.add(item.id)
  skip.push(item.secret)
  return item
}

try {
  const ping = {jsonrpc:'2.0',id:1,method:'ping'}
  await raw(null,405,{},'GET')
  await raw(ping,403,{origin:'https://denied.test'})
  await raw(ping,403,{origin:'null'},'GET')
  await raw(ping,400,{'mcp-protocol-version':'unsupported'})
  await raw(ping,406,{accept:'application/json'})
  await raw(ping,415,{'content-type':'text/plain'})
  await raw(ping,401,{'x-api-key':'invalid'})
  await raw(ping,400,admin.login)
  const operator=await request('/mcp',{...admin.login,accept:'application/json, text/event-stream'},ping,'POST',[403])
  assert.equal(operator.code,403)
  assert.equal((await raw(ping,200,{origin:root})).id,1)
  assert.equal((await raw('{',400)).error.code,-32700)
  assert.equal((await raw([],400)).error.code,-32600)
  assert.equal((await raw({...ping, method:'missing'},200)).error.code,-32601)
  await raw({jsonrpc:'2.0',method:'notifications/initialized'},202)
  await raw({jsonrpc:'2.0',method:'tools/call',params:{name:'sandbox_create',arguments:{idempotencyKey:randomUUID()}}},400)
  const first = await http()
  const next = await http(second)
  const foreign = await http(second,other.opts.apiKey)
  const stdio = await connect(new StdioClientTransport({
    command:resolve('target/debug/opensandbox'),args:['mcp'],
    env:{OPENSANDBOX_MCP_URL:second+'/mcp',E2B_API_KEY:key}
  }))
  const {tools} = await first.listTools()
  clean(tools)
  assert.ok(tools.every(t=>t.inputSchema.type==='object' && t.inputSchema.additionalProperties===false))
  assert.deepEqual((await stdio.listTools()).tools,tools)
  await assert.rejects(first.callTool({name:'unknown',arguments:{}}),e=>e.code===-32602)
  await call(first,'sandbox_create',{idempotencyKey:randomUUID(),_admin:true},'invalid')
  await call(first,'sandbox_create',{idempotencyKey:randomUUID(),cpuCount:16},'quota')
  const scope=await scoped(['sandbox_list','sandbox_status','tools_search'])
  const read=await http(second,scope.secret)
  assert.deepEqual((await read.listTools()).tools.map(t=>t.name),scope.mcpTools)
  assert.deepEqual((await call(read,'tools_search',{query:'command'})).tools,[])
  const denied=await call(read,'sandbox_create',{idempotencyKey:randomUUID()},'forbidden')
  const bypass=await request('/sandboxes',{'x-api-key':scope.secret},{},'POST',[403])
  assert.equal(bypass.code,403)
  console.log('PASS MCP 2025-11-25 无状态 HTTP 与 stdio、传输拒绝、协议错误、权限发现、禁止 Key 绕过和配额')

  const draft=await call(first,'sandbox_create',{idempotencyKey:randomUUID(),visibility:'private'})
  const ref={sandboxID:draft.sandboxID}
  boxes.add(ref.sandboxID)
  assert.equal((await call(stdio,'sandbox_status',ref)).visibility,'private')
  assert.ok(!(await call(read,'sandbox_list')).sandboxes.some(s=>s.sandboxID===ref.sandboxID))
  await call(read,'sandbox_status',ref,'not_found')
  await call(next,'sandbox_delete',ref)
  boxes.delete(ref.sandboxID)
  console.log('PASS MCP 不同身份隔离私享会话，原 Key 跨传输可继续使用')
  const initial=await demo.quota()
  const creation={idempotencyKey:randomUUID(),templateID:'web',timeout:240,idleSeconds:120}
  const {sandboxID}=await call(first,'sandbox_create',creation)
  boxes.add(sandboxID)
  const box={sandboxID}
  const run=(actor,name,args={},reason)=>call(actor,name,{...box,...args},reason)
  // 既有通用 Key 改成工具专用 Key 后，旧的数据面授权也必须失效。
  const limited=await scoped(undefined)
  const old=await request('/sandboxes/'+sandboxID+'/connect',{'x-api-key':limited.secret},{})
  skip.push(old.envdAccessToken,old.trafficAccessToken)
  const envd={'e2b-sandbox-id':sandboxID,'x-access-token':old.envdAccessToken}
  assert.equal(await request('/health',envd),true)
  await demo.ui('keys/'+limited.id,{mcpTools:['sandbox_status']},'PATCH')
  assert.equal((await request('/health',envd,undefined,'GET',[404])).code,404)
  const allowed=await http(second,limited.secret)
  assert.equal((await run(allowed,'sandbox_status')).state,'running')
  await run(allowed,'sandbox_delete',{},'forbidden')
  assert.equal((await call(next,'sandbox_create',creation)).sandboxID,sandboxID)
  await call(stdio,'sandbox_create',{...creation,timeout:120},'conflict')
  assert.equal((await call(read,'sandbox_list')).sandboxes.filter(s=>s.sandboxID===sandboxID).length,1)
  await run(read,'command_run',{command:'true'},'forbidden')
  await run(read,'command_run',{argv:['id']},'forbidden')
  await run(allowed,'command_run',{argv:['id']},'forbidden')
  await run(foreign,'command_run',{argv:['id']},'not_found')
  await run(foreign,'sandbox_status',{},'not_found')
  await run(foreign,'command_run',{command:'true'},'not_found')
  assert.equal((await run(first,'sandbox_renew',{timeout:180})).state,'running')
  const endpoint=await run(first,'endpoint_get',{port:8000})
  assert.equal(endpoint.status,200)
  assert.match(endpoint.content,/OpenSandbox/)
  await run(first,'endpoint_get',{port:8888},'port_denied')
  const path='proof.txt'
  const content='a'.repeat(65535)+'中文'
  await run(stdio,'file_write',{path,content})
  const page=await run(next,'file_read',{path})
  assert.equal(page.nextOffset,65535)
  assert.ok(page.content+(await run(next,'file_read',{path,offset:page.nextOffset})).content===content)
  assert.ok((await run(next,'file_list',{path:'/home/user'})).entries.some(r=>r.name===path))
  await run(first,'file_read',{path:'../outside'},'guest')
  await run(first,'file_delete',{path})
  await run(first,'file_read',{path},'guest')
  await run(first,'file_write',{path,content:'persist'})
  const code={language:'javascript',code:'globalThis.saved = 42; saved'}
  assert.ok((await run(first,'code_run',code)).events.some(e=>e.type==='result' && e.text==='42'))
  await run(first,'code_run',{...code, code:'throw new Error("test")'},'code_failed')
  const failed=await run(first,'command_run',{command:'printf error >&2; exit 7'},'command_failed')
  assert.equal(failed.exitCode,7)
  assert.equal(failed.stderr,'error')
  console.log('PASS 跨副本幂等、跨 Team 隔离、授权 GET、文件分页、代码和非零退出')

  // argv 不经过 Bash，即使参数像重定向、变量、命令替换，也只能作为子进程的原始参数。
  const schema=tools.find(t=>t.name==='command_run').inputSchema
  assert.equal(schema.properties.argv.type,'array')
  assert.equal(schema.oneOf.length,2)
  for (const bad of [{},{argv:[]},{argv:['printf',1]},{argv:['true'],command:'false'},
    {argv:Array(65).fill('true')},{argv:['printf','bad\0argument']}]) {
    await run(first,'command_run',bad,'invalid')
  }
  const args=['','a b',"'",'$HOME','$(touch should-not-exist)','; exit 7','*','\n中文']
  const direct=await run(stdio,'command_run',{
    argv:['node','-e','if(process.getuid()!==1000) process.exit(70);process.stdout.write(JSON.stringify(process.argv.slice(1)));process.stderr.write(process.cwd())',...args],
    cwd:'/tmp',
  })
  assert.deepEqual(JSON.parse(direct.stdout),args)
  assert.equal(direct.stderr,'/tmp')
  assert.equal(direct.exitCause,'exit')
  assert.equal(direct.exitCode,0)
  const literal=await run(first,'command_run',{argv:['node','-e','process.exit(124)']},'command_failed')
  assert.equal(literal.exitCode,124)
  assert.equal(literal.exitCause,'exit')
  const deadline=await run(stdio,'command_run',{argv:['sleep','10'],seconds:1},'command_failed')
  assert.equal(deadline.exitCode,124)
  assert.equal(deadline.exitCause,'timeout')
  const runner=await scoped(['command_run'])
  const onlyRun=await http(second,runner.secret)
  const {pid}=await run(onlyRun,'command_run',{argv:['sleep','12'],background:true})
  await run(onlyRun,'command_wait',{pid},'forbidden')
  await run(onlyRun,'command_cancel',{pid},'forbidden')
  const waiting=await run(next,'command_wait',{pid,waitSeconds:0})
  assert.equal(waiting.waitTimedOut,true)
  assert.equal(waiting.exitCode,null)
  assert.ok((await run(first,'command_cancel',{pid})).cancelRequested)
  const cancelled=await run(stdio,'command_wait',{pid},'command_failed')
  assert.equal(cancelled.exitCode,137)
  assert.equal(cancelled.exitCause,'cancelled')
  console.log('PASS MCP argv 字面量、单工具授权、跨读者取消和退出码 124 的真实来源')

  // 完成标记随最后一页返回。窗口之外的历史应当明示缺口，不能伪造成完整输出。
  let chunk=await run(first,'command_run',{command:"printf '%0600000d' 1"})
  assert.equal(chunk.truncated,true)
  assert.equal(chunk.hasMore,true)
  let kept=Buffer.byteLength(chunk.stdout)
  while (chunk.exitCode===null) {
    const cursor=chunk.nextStdout
    chunk=await run(next,'command_logs',{pid:chunk.pid,stdoutOffset:cursor,stderrOffset:chunk.nextStderr})
    assert.ok(chunk.nextStdout>cursor)
    assert.equal(chunk.truncated,false)
    kept+=Buffer.byteLength(chunk.stdout)
  }
  assert.equal(chunk.exitCode,0)
  assert.equal(chunk.nextStdout,600000)
  assert.equal(kept,512*1024)

  const job=await run(first,'command_run',{background:true,stdin:true,
    command:'printf ready; printf check >&2; read line; printf "$line"; printf done >&2'})
  const task={pid:job.pid}
  const partial=await until(async()=>{
    const log=await run(first,'command_logs',task)
    return log.stdout==='ready' && log.stderr==='check' && log
  },'等待后台输出')
  assert.equal((await run(first,'command_wait',{...task,waitSeconds:0})).waitTimedOut,true)
  await first.close()
  clients.delete(first)
  const resumed=await run(stdio,'command_logs',task)
  assert.equal(resumed.nextStdout,partial.nextStdout)
  assert.equal(resumed.nextStderr,partial.nextStderr)
  assert.ok((await run(next,'command_list')).processes.some(p=>p.pid===job.pid && p.running && !p.config))
  await run(foreign,'command_logs',task,'not_found')
  await run(stdio,'command_input',{...task,content:'中文\n',close:true})
  const end=await run(next,'command_wait',{...task,stdoutOffset:partial.nextStdout,stderrOffset:partial.nextStderr})
  assert.equal(end.stdout,'中文')
  assert.equal(end.stderr,'done')
  assert.equal(end.exitCode,0)
  assert.equal(end.nextStdout,11)
  assert.equal(end.waitTimedOut,false)
  const long=await run(next,'command_run',{command:'printf private; sleep 35',background:true})
  const wait={pid:long.pid,waitSeconds:12}
  const reader=await scoped(['command_wait'])
  const before=await http(root,reader.secret)
  const held=[before,next,stdio,stdio].map(actor=>run(actor,'command_wait',wait,'*'))
  // 配额读取不占执行并发，避免就绪探测本身与第四个观察者抢最后一个名额。
  await until(async()=> (await demo.quota()).concurrency===4,'等待读者占满实例队列',6)
  assert.equal((await run(next,'sandbox_status',{},'*')).error?.code,429)
  await demo.ui('keys/'+reader.id,{mcpTools:['sandbox_list']},'PATCH')
  assert.ok((await run(stdio,'command_cancel',{pid:long.pid})).cancelRequested)
  const [revoked,...ends]=await Promise.all(held)
  assert.equal(revoked.error.code,403)
  assert.equal(revoked.stdout,undefined)
  assert.ok(ends.every(r=>r.exitCode===137 && r.error.reason==='command_failed'))
  assert.deepEqual((await before.listTools()).tools.map(t=>t.name),['sandbox_list'])
  await demo.ui('keys/'+reader.id,{enabled:false},'PATCH')
  await raw(ping,401,{'x-api-key':reader.secret})
  console.log('PASS 后台任务断开、双游标、输入与等待超时、四读者满载终止、等待期间撤权')

  const shape={cpuCount:1.25,memoryMB:384,diskSizeMB:96}
  const resized=await run(next,'sandbox_resize',shape)
  for(const [k,v] of Object.entries(shape)) assert.equal(resized.actual[k],v)
  const paused=await run(next,'sandbox_pause')
  assert.equal(paused.state,'paused')
  assert.equal(paused.populated,false)
  assert.equal((await run(next,'sandbox_status')).state,'paused')
  const interrupted=await run(next,'command_logs',task,'conflict')
  assert.equal(interrupted.outcome,'unknown')
  assert.equal(interrupted.pid,task.pid)
  assert.equal(interrupted.exitCode,undefined)
  const snap=await run(next,'snapshot_create',{retentionSeconds:600})
  snapshots.add(snap.snapshotID)
  assert.ok((await call(stdio,'snapshot_list')).snapshots.some(s=>s.snapshotID===snap.snapshotID))
  const clone=await call(next,'sandbox_create',{idempotencyKey:randomUUID(),templateID:snap.snapshotID})
  boxes.add(clone.sandboxID)
  assert.equal((await call(stdio,'file_read',{sandboxID:clone.sandboxID,path})).content,'persist')
  await call(next,'sandbox_delete',{sandboxID:clone.sandboxID})
  boxes.delete(clone.sandboxID)
  await call(next,'snapshot_delete',{snapshotID:snap.snapshotID})
  snapshots.delete(snap.snapshotID)
  assert.equal((await run(stdio,'sandbox_connect')).state,'running')
  assert.ok((await run(stdio,'code_run',{language:'javascript',code:'saved'})).events.some(e=>e.text==='42'))
  assert.equal((await run(next,'file_read',{path})).content,'persist')
  assert.equal((await run(next,'sandbox_delete')).state,'deleted')
  boxes.delete(sandboxID)
  await run(next,'sandbox_status',{},'not_found')
  const protectedBox=await request('/sandboxes',demo.login,{envVars:{TOPSECRET:secret}})
  skip.push(protectedBox.envdAccessToken,protectedBox.trafficAccessToken)
  try {
    await call(next,'command_run',{sandboxID:protectedBox.sandboxID,command:'true'},'secrets')
    await call(next,'command_run',{sandboxID:protectedBox.sandboxID,argv:['id']},'secrets')
    await call(next,'file_read',{sandboxID:protectedBox.sandboxID,path},'secrets')
    await call(next,'sandbox_list')
  } finally {
    await request('/sandboxes/'+protectedBox.sandboxID,demo.login,undefined,'DELETE')
  }
  const remaining=await demo.quota()
  for (const name of ['active','sessions','snapshots','concurrency']) assert.equal(remaining[name],initial[name])
  const rows=await demo.ui('requests?q=MCP')
  clean(rows)
  assert.ok(rows.some(r=>r.rid===failed.requestID && r.route==='MCP command_run' && r.sid===sandboxID && r.status===422))
  assert.ok(rows.some(r=>r.rid===denied.requestID && r.status===403))
  assert.ok(rows.every(r=>!JSON.stringify(r).includes('printf private')))
  console.log('PASS 生效规格、暂停归零、快照创建与恢复、内存连续性、释放、密文权限和审计脱敏')
} finally {
  for(const actor of clients) await actor.close()
  for(const id of boxes) await demo.remove(id)
  for(const id of snapshots) await demo.api('/snapshots/'+id,undefined,'DELETE',{},[404])
  for(const id of keys) await demo.ui('keys/'+id,undefined,'DELETE')
  for(const actor of [demo,other,admin]) await actor.logout()
}
