// 只操作隔离命名空间。服务由 gVisor 内的 Node 提供，所有外部请求均验证 TLS 和目标主机。
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import https from 'node:https'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import grpc from '@grpc/grpc-js'
import WebSocket from 'ws'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { assert, client, request, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]+$/)
const tlsPort = Number(process.env.OPENSANDBOX_TLS_PORT)
const base = 'ports-'+randomUUID()+'.test'
const demo = await client(), other = await client('other')
const files = mkdtempSync(join(tmpdir(),'port-test-'))
const openSockets = new Set()
const secret = randomUUID()
const apiPort = 8070, rpcPort = 8071
const allowedPorts = [apiPort,rpcPort]
let domain, key, box, ca, rpc
function cert(){
  const ssl=(...args)=>execFileSync('openssl',args,{cwd:files,stdio:'ignore'})
  ssl('req','-x509','-newkey','rsa:2048','-nodes','-subj','/CN=test-ca','-days','1','-keyout','ca.key','-out','ca.pem')
  ssl('req','-newkey','rsa:2048','-nodes','-subj','/CN=*.'+base,'-addext','subjectAltName=DNS:*.'+base,'-keyout','tls.key','-out','tls.req')
  ssl('x509','-req','-in','tls.req','-days','1','-copy_extensions','copy','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-out','tls.pem')
  const pem=name=>readFileSync(join(files,name),'utf8')
  ca=pem('ca.pem')
  return {name:'*.'+base,tls:'1.3',certificate:pem('tls.pem'),privateKey:pem('tls.key')}
}
const host=port=>port+'-'+box.sandboxID+'.'+base
const traffic=()=>({'e2b-traffic-access-token':box.trafficAccessToken})
function open(path,method='GET',body,headers={},port=apiPort){
  const servername=host(port)
  return new Promise((resolve,reject)=>{
    const req=https.request({hostname:'127.0.0.1',servername,port:tlsPort,ca,agent:false,path,method,
      headers:{host:servername+':'+tlsPort,...traffic(),...headers}},resolve)
    req.on('error',reject)
    req.setTimeout(12000,()=>req.destroy(new Error('端口请求超时')))
    req.end(body)
  })
}
async function get(...args){
  const r=await open(...args)
  const parts=[]
  for await(const data of r)parts.push(data)
  const text=Buffer.concat(parts).toString()
  assert.ok(!text.includes(secret) && !text.includes(box.trafficAccessToken),'凭据泄漏')
  return {status:r.statusCode,headers:r.headers,text}
}
async function post(path,data){
  const r=await get(path,'POST',JSON.stringify(data),{'content-type':'application/json'})
  assert.equal(r.status,200)
  return JSON.parse(r.text)
}
function ws(){
  const name=host(apiPort)
  const socket=new WebSocket('wss://'+name+':'+tlsPort+'/socket',{
    handshakeTimeout:5000,ca,servername:name,perMessageDeflate:false,
    lookup:(_name,opts,done)=>opts.all?done(null,[{address:'127.0.0.1',family:4}]):done(null,'127.0.0.1',4),
    headers:{...traffic(),authorization:secret,cookie:secret},
  })
  openSockets.add(socket)
  socket.on("error",()=>{})
  socket.on('close',()=>openSockets.delete(socket))
  return socket
}
async function live(headers={}){
  const r=await open('/live','GET',undefined,headers)
  assert.equal(r.statusCode,200)
  r.on('error',()=>{})
  const [data]=await once(r,'data')
  assert.match(data.toString(),/data: open/)
  return r
}
function echoRpc(method) {
  const meta=new grpc.Metadata()
  meta.set('e2b-traffic-access-token',box.trafficAccessToken)
  meta.set('authorization',secret)
  // 示例消息为 protobuf StringValue。
  const encode=s=>Buffer.concat([Buffer.from([10,Buffer.byteLength(s)]),Buffer.from(s)])
  const decode=b=>b.subarray(2).toString()
  const stream=rpc.makeServerStreamRequest('/opensandbox.Echo/'+method,encode,decode,'grpc-ok',meta,{deadline:Date.now()+8000})
  return new Promise(resolve=>{
    const data=[]
    stream.on('data',v=>{
      data.push(v)
      if(method==='Hold')stream.cancel()
    })
    stream.on('error',()=>{})
    stream.on('status',status=>resolve({code:status.code,data}))
  })
}

async function legacyImage(image){
  // 仅在显式指定旧镜像的独占验收中切换本测试节点。临时目录只指定已迁移的签名镜像，不修改 .cache/image。
  assert.match(image,/^[0-9a-f]{64}$/)
  const cwd=process.cwd()
  const old=join(files,'old')
  const run=(dir,action)=>execFileSync(join(cwd,'target/debug/opensandbox'),[action],{cwd:dir,stdio:'ignore'})
  execFileSync(join(cwd,'target/debug/opensandbox'),['distribution','verify-packs','public',image])
  mkdirSync(join(old,'.cache'),{recursive:true})
  execFileSync('cp',['-L',join(cwd,'.cache/runsc'),join(old,'.cache/runsc')])
  writeFileSync(join(old,'.cache/image'),image)
  run(cwd,'worker-down')
  try {
    run(old,'worker-up')
    const created=await request('/sandboxes',{'x-api-key':key.secret},{templateID:'web',timeout:180},'POST',[503])
    if(!created.sandboxID)throw Error('旧模板创建失败 '+created.reason+' '+created.message)
    box=created
    await demo.api('/sandboxes/'+box.sandboxID+'/pause',{})
  } finally {
    run(old,'worker-down')
    run(cwd,'worker-up')
  }
  await until(async()=>{
    try {
      const r=await get('/','GET',undefined,{},8000)
      return r.status===200 && r.text.includes('OpenSandbox')
    } catch {return false}
  },'旧镜像检查点恢复后的 GET 预览',12)
  assert.equal((await get('/','POST','',{},8000)).status,501)
  await demo.remove(box.sandboxID)
  box=null
  console.log('PASS 保留旧镜像检查点的授权 GET 预览，拒绝旧 Guest 不支持的协议')
}

try {
  domain=await demo.ui('domains',cert())
  key=await demo.ui('keys',{description:'test app port'})
  if(process.env.OPENSANDBOX_TEST_OLD_IMAGE)await legacyImage(process.env.OPENSANDBOX_TEST_OLD_IMAGE)
  box=await request('/sandboxes',{'x-api-key':key.secret},{templateID:'node',memoryMB:384,timeout:180,idleSeconds:90,network:{allowedPorts}})
  const sid=box.sandboxID
  const tool=(type,args)=>demo.ui('sandboxes/'+sid+'/tool',{type,...args})
  await tool('write',{path:'app.cjs',data:readFileSync(new URL('./service-app.cjs',import.meta.url)).toString('base64')})
  const {pid}=await tool('background',{code:'exec node app.cjs'})
  assert.ok(pid)
  let last
  try {
    await until(async()=>{
      try{last=await get('/health');return last.status===200}catch{ return false }
    },'沙箱应用 TLS 就绪',14)
  } catch(e) {
    const state=await demo.api('/sandboxes/'+sid+'/commands/'+pid+'/logs')
    console.error('应用握手状态',last?.status, last?.text && JSON.parse(last.text).reason, '客体任务状态',state.running,state.exitCode)
    throw e
  }
  const privateHeaders={cookie:secret,authorization:secret,'x-opensandbox-worker':secret,'x-api-key':secret,'x-access-token':secret,'x-forwarded-host':secret}
  for(const method of ['GET','POST','PUT','PATCH','DELETE','OPTIONS','HEAD']){
    const path='/echo?q=%E4%B8%AD%E6%96%87&v=2'
    const data=['POST','PUT','PATCH'].includes(method)?'请求正文':''
    const r=await get(path,method,data,privateHeaders)
    assert.equal(r.status,method==='POST'?201:200)
    assert.equal(r.headers['set-cookie'],undefined)
    assert.equal(r.headers['x-opensandbox-worker'],undefined)
    assert.equal(r.headers.etag,'"fixture"')
    if(method==='HEAD')assert.equal(r.text,'')
    else assert.deepEqual(JSON.parse(r.text),{method,path,host:'127.0.0.1:8070',body:data})
  }
  assert.equal((await get('/health','GET',undefined,{'e2b-traffic-access-token':box.envdAccessToken})).status,404)
  assert.equal((await get('/health','GET',undefined,{host:'wrong.test'})).status,403)
  assert.equal((await get('/health','GET',undefined,{},8101)).status,403)
  assert.equal((await get('/large')).status,413)
  assert.equal((await get('/echo','POST','x'.repeat(1024*1024+1))).status,413)
  const foreign=await other.api('/sandboxes',{})
  try {
    assert.equal((await get('/health','GET',undefined,{'e2b-traffic-access-token':foreign.trafficAccessToken})).status,404)
  } finally {await other.remove(foreign.sandboxID)}
  console.log('PASS 数据域真实 TLS、七种 HTTP 方法、路径正文、敏感头隔离、跨租户及请求响应上限')

  const links='/sandboxes/'+sid+'/ports/'+apiPort+'/links'
  const grant=await request(links,demo.login,{expiresIn:60})
  const limited={'e2b-traffic-access-token':grant.token}
  for(const method of ['GET','HEAD'])assert.equal((await get('/health',method,undefined,limited)).status,200)
  for(const method of ['PUT','PATCH','POST','DELETE','OPTIONS'])assert.equal((await get('/health',method,undefined,limited)).status,403)
  assert.equal((await get('/health','GET',undefined,limited,rpcPort)).status,404)
  const share=await live(limited)
  await request(links+'/'+grant.id,demo.login,undefined,'DELETE')
  await until(()=>share.destroyed,'撤销分享后关闭存量 TLS 连接',5)
  assert.equal((await get('/health','GET',undefined,limited)).status,404)
  console.log('PASS 被分享端口仅接受 GET 和 HEAD，跨端口拒绝、存量 SSE 随撤权中止')
  const actor=new Client({name:'app-test',version:'1.0.0'})
  const transport=new StreamableHTTPClientTransport(new URL('https://'+host(apiPort)+':'+tlsPort+'/mcp'),{
    fetch:async(url,opts)=>{
      assert.equal(new URL(url).pathname,'/mcp')
      const r=await get('/mcp',opts.method,opts.body,Object.fromEntries(new Headers(opts.headers)))
      return new Response(r.status===202?null:r.text,{status:r.status,headers:r.headers})
    }
  })
  try {
    await actor.connect(transport)
    assert.equal(actor.getServerVersion().name,'sandbox-example')
    assert.equal((await actor.listTools()).tools[0].name,'echo')
    assert.equal((await actor.callTool({name:'echo',arguments:{value:'app-tool'}})).content[0].text,'app-tool')
  } finally {await actor.close()}
  const task=async(method,params)=>(await post('/a2a',{jsonrpc:'2.0',id:1,method,params})).result
  const sent=await task('message/send',{message:{kind:'message',role:'user',messageId:randomUUID(),parts:[{kind:'text',text:'sample'}]}})
  assert.equal((await task('tasks/get',{id:sent.id})).status.state,'working')
  assert.equal((await task('tasks/cancel',{id:sent.id})).status.state,'canceled')
  const input=JSON.stringify({threadId:randomUUID(),runId:randomUUID()})
  const events=await open('/ag-ui','POST',input,{'content-type':'application/json'})
  const [first]=await once(events,'data')
  assert.match(first.toString(),/RUN_STARTED/)
  assert.doesNotMatch(first.toString(),/RUN_FINISHED/)
  events.destroy()
  const again=await get('/ag-ui','POST',input,{'last-event-id':'1','content-type':'application/json'})
  const rows=again.text.split('\n').filter(s=>s.startsWith('data: ')).map(s=>JSON.parse(s.slice(6)))
  assert.deepEqual(rows.map(e=>e.type),['TEXT_MESSAGE_START','TEXT_MESSAGE_CONTENT','TEXT_MESSAGE_END','RUN_FINISHED'])
  assert.equal(rows[1].delta,'完成')
  const session=async id=>JSON.parse((await get('/stable','POST',id)).text)
  const publish=async(version,endpoint='stable')=>(await get('/release','POST',JSON.stringify({endpoint,version}))).status
  assert.deepEqual(await session('old'),{version:'v1',message:'hello',count:1})
  assert.equal(await publish('v2'),200)
  assert.deepEqual(await session('new'),{version:'v2',message:'你好',count:1})
  assert.deepEqual(await session('old'),{version:'v1',message:'hello',count:2})
  assert.equal(await publish('bad'),400)
  assert.equal(await publish('v1','wrong'),400)
  assert.equal((await session('unchanged')).version,'v2')
  assert.equal(await publish('v1'),200)
  assert.equal((await session('after')).version,'v1')
  assert.deepEqual(await session('new'),{version:'v2',message:'你好',count:2})
  assert.deepEqual(JSON.parse((await get('/release')).text).map(v=>v.version),['v1','v2','v1'])
  console.log('PASS 客体 MCP 发现与调用、A2A 任务取消、AG-UI 流和断点恢复、应用内版本切换回退')

  const socket=ws()
  await once(socket,'open')
  for(const data of ['你好',Buffer.from([0,1,2,255])]){
    const message=once(socket,'message')
    socket.send(data)
    const [echo,binary]=await message
    assert.ok(echo.equals(Buffer.from(data)))
    assert.equal(binary,Buffer.isBuffer(data))
  }
  socket.close(1000)
  assert.equal((await once(socket,'close'))[0],1000)
  const channelHost=host(rpcPort)
  rpc=new grpc.Client('127.0.0.1:'+tlsPort,grpc.credentials.createSsl(Buffer.from(ca)),{
    'grpc.ssl_target_name_override':channelHost,'grpc.default_authority':channelHost,'grpc.enable_retries':0
  })
  assert.deepEqual(await echoRpc('Watch'),{code:0,data:['grpc-ok','grpc-ok']})
  assert.equal((await echoRpc('Deny')).code,grpc.status.PERMISSION_DENIED)
  assert.deepEqual(await echoRpc('Hold'),{code:grpc.status.CANCELLED,data:['grpc-ok']})
  const count=async()=>JSON.parse((await get('/health')).text).streams
  await until(async()=> (await count())===0,'gRPC 取消应传至沙箱',6)
  rpc.close()
  rpc=null
  console.log('PASS WebSocket 文本、二进制和关闭握手，gRPC 服务端流、取消和 trailers 成败语义')

  const reason=async(response,code,reason)=>{
    const id=response.headers['x-request-id']
    assert.ok(id)
    const row=await until(async()=>(await demo.ui('requests?q='+id))[0],'写入流终态',5)
    assert.equal(row.status,code)
    assert.equal(row.reason,reason)
  }
  const detached=await live()
  detached.destroy()
  await until(async()=> (await count())===0,'断开时回收沙箱内 HTTP 流',6)
  await reason(detached,499,'client_closed')
  const active=await live()
  const remote=ws()
  await once(remote,'open')
  const network=ports=>demo.api('/sandboxes/'+sid,{network:{allowedPorts:ports}},'PATCH')
  await network([rpcPort])
  await until(()=>active.destroyed && remote.readyState===WebSocket.CLOSED,'端口撤销应终止 SSE 和 WS',6)
  await reason(active,403,'port_denied')
  assert.equal((await get('/health')).status,403)
  await network(allowedPorts)
  await demo.api('/sandboxes/'+sid+'/pause',{})
  assert.equal((await get('/health','GET',undefined,{},8101)).status,403)
  assert.equal((await demo.api('/sandboxes/'+sid)).state,'paused')
  assert.equal((await get('/health')).status,200)
  const old=await live()
  await demo.ui('domains/'+domain.id,cert(),'PATCH')
  await until(()=>old.destroyed,'证书轮换后终止旧 TLS 连接',6)
  await reason(old,404,'not_found')
  await until(async()=>{
    try {return (await get('/health')).status===200} catch {return false}
  },'新证书通过新 CA 验签',6)
  const held=await live()
  const silent=get('/stall')
  await until(async()=> (await count())===2,'等候响应头的请求已到达沙箱',5)
  await demo.ui('keys/'+key.id,{enabled:false},'PATCH')
  await until(()=>held.destroyed,'停用密钥后终止存量 SSE',6)
  await reason(held,404,'not_found')
  assert.equal((await silent).status,404)
  assert.equal((await get('/health')).status,404)
  const owner=await demo.api('/sandboxes/'+sid+'/connect',{})
  await until(async()=>{
    const r=await get('/health','GET',undefined,{'e2b-traffic-access-token':owner.trafficAccessToken})
    return JSON.parse(r.text).streams===0
  },'停用密钥时关闭首包等待和存量连接',6)
  await until(async()=> (await demo.quota()).concurrency===0,'归还流式并发',6)
  const records=await demo.ui('requests?q=/ports/')
  for(const value of [secret,key.secret,box.trafficAccessToken,box.envdAccessToken]){
    assert.ok(value && !JSON.stringify(records).includes(value),'审计记录不应包含明文凭据')
  }
  console.log('PASS 客户端断开、证书轮换、撤销端口和密钥时关闭连接、拒绝越权唤醒、授权恢复和并发回收')
} finally {
  rpc?.close()
  for(const ws of openSockets)ws.terminate()
  if(box) await demo.remove(box.sandboxID)
  if(key) await demo.ui('keys/'+key.id,undefined,'DELETE')
  if(domain) await demo.ui('domains/'+domain.id,undefined,'DELETE')
  for(const who of [demo,other])await who.logout()
  rmSync(files,{recursive:true,force:true})
}
