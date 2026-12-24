// 复用隔离测试库和 Guest 镜像，脚本自行启动并关闭专属服务。不同回环地址模拟不同 Pod。
import assert from 'node:assert/strict'
import {spawn,spawnSync,execFileSync} from 'node:child_process'
import {createServer} from 'node:net'
import {request as https} from 'node:https'
import {once} from 'node:events'
import {readFileSync,mkdtempSync,rmSync,existsSync} from 'node:fs'
import {setTimeout as sleep} from 'node:timers/promises'
import {randomBytes} from 'node:crypto'

const env=process.env,ns=env.OPENSANDBOX_NAMESPACE,node=env.OPENSANDBOX_NODE,state=env.OPENSANDBOX_STATE
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(node||'',/^[a-zA-Z0-9_-]{1,80}$/)
assert.ok(state&&!existsSync(state+'/runs/'+ns),'需要尚未启动服务的独立测试空间')
assert.equal(env.OPENSANDBOX_EXECUTOR||'local','local')
assert.equal(env.OPENSANDBOX_URL,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
const dir=mkdtempSync(state+'/routes-'),bin=process.cwd()+'/target/debug/opensandbox'
const loop='127.0.0.1',worker='127.0.0.2',port=Number(env.OPENSANDBOX_WORKER_PORT)
const processes=[]
let fallback=0
const trap=createServer(socket=>{fallback++;socket.destroy()})
async function listen(server,port=0){
  server.listen(port,loop)
  await once(server,'listening')
  return server.address().port
}
async function launch(role,params,base){
  const child=spawn(bin,[role],{env:{...env,OPENSANDBOX_TLS_PORT:'0',OPENSANDBOX_STATELESS_API:'0',...params},stdio:['ignore','pipe','pipe']})
  processes.push(child)
  child.stdout.resume()
  child.stderr.resume()
  const end=Date.now()+30000
  while(Date.now()<end){
    assert.equal(child.exitCode,null,role+' 提前退出')
    const r=await fetch(base+'/readyz',{redirect:'error',signal:AbortSignal.timeout(1000)}).catch(()=>null)
    if(r?.ok){
      const ready=await r.json()
      if(role==='worker')assert.ok(ready.namespace===ns&&ready.node===node)
      else if(params.OPENSANDBOX_STATELESS_API==='1')assert.ok(ready.instance&&!existsSync(params.OPENSANDBOX_STATE))
      else assert.ok(ready.instance===readFileSync(state+'/runs/'+ns+'/api-'+params.OPENSANDBOX_PORT+'.instance','utf8').trim())
      return
    }
    await sleep(150)
  }
  throw new Error(role+' 启动超时')
}
async function stop(child){
  if(child.exitCode!==null||child.signalCode!==null)return
  const done=once(child,'exit')
  child.kill('SIGTERM')
  await done
}

// 仅为本次测试签发数据域，TLS 从 API 进入，随后经 Worker 升级通道访问真实 Guest 服务。
async function portCheck(tenant,box,port){
  const suffix='routes-'+randomBytes(5).toString('hex')+'.test'
  const ssl=(...args)=>execFileSync('openssl',args,{cwd:dir,stdio:['ignore','pipe','pipe']})
  ssl('req','-x509','-newkey','rsa:2048','-nodes','-subj','/CN=test-ca','-days','1','-keyout','ca.key','-out','ca.pem')
  ssl('req','-newkey','rsa:2048','-nodes','-subj','/CN=*.'+suffix,'-addext','subjectAltName=DNS:*.'+suffix,'-keyout','tls.key','-out','tls.req')
  ssl('x509','-req','-in','tls.req','-days','1','-copy_extensions','copy','-CA','ca.pem','-CAkey','ca.key','-CAcreateserial','-out','tls.pem')
  const file=name=>readFileSync(dir+'/'+name,'utf8')
  const domain=await tenant.ui('domains',{name:'*.'+suffix,tls:'1.3',certificate:file('tls.pem'),privateKey:file('tls.key')})
  try{
    const servername='8000-'+box.sandboxID+'.'+suffix
    const connect=()=>new Promise((resolve,reject)=>{
      const req=https({hostname:loop,servername,port,ca:file('ca.pem'),agent:false,
        headers:{host:servername+':'+port,'e2b-traffic-access-token':box.trafficAccessToken}},resolve)
      req.on('error',reject)
      req.setTimeout(12000,()=>req.destroy(new Error('端口转发超时')))
      req.end()
    })
    // 数据域证书由网关定时换入。仅等待尚未加载新 SNI 的握手失败，不重放已送达的请求。
    const end=Date.now()+10000
    let response
    while(!response){
      try{response=await connect()}catch(e){
        if(e.code!=='EPROTO'||Date.now()>=end)throw e
        await sleep(250)
      }
    }
    assert.equal(response.statusCode,200)
    const chunks=[]
    for await(const chunk of response)chunks.push(chunk)
    assert.ok(Buffer.concat(chunks).toString().includes('OpenSandbox'))
  }finally{await tenant.ui('domains/'+domain.id,undefined,'DELETE')}
}

try{
  // 无状态模式缺少路由，以及任意模式显式设置非法值，均须在迁移、绑定端口之前失败。
  for(const raw of [undefined,'{}','{"n":"worker:80"}','{"n":"http://worker"}','{"n":"first","n":"second"}']){
    const invalid={...env,OPENSANDBOX_STATELESS_API:raw===undefined?'1':'0',OPENSANDBOX_STATE:dir+'/absent'}
    if(raw===undefined)delete invalid.OPENSANDBOX_WORKER_ROUTES
    else invalid.OPENSANDBOX_WORKER_ROUTES=raw
    const outcome=spawnSync(bin,['serve'],{env:invalid,encoding:'utf8',timeout:4000})
    assert.ok(outcome.status===1&&outcome.stderr.includes('路由'),'未在启动阶段拒绝无效路由')
  }
  console.log('PASS 无状态 API 缺少映射、空表、地址带端口或协议、重复键均拒绝启动')
  // 默认地址放哨兵，任何一次遗漏映射的回环访问都必须导致测试失败。
  await listen(trap,port)
  const extra=createServer(),secure=createServer(),api=createServer()
  const other=await listen(extra),tls=await listen(secure),independent=await listen(api)
  extra.close();secure.close();api.close()
  await launch('worker',{OPENSANDBOX_WORKER_BIND:worker},'http://'+worker+':'+port)
  const routes=JSON.stringify({[node]:worker})
  await launch('serve',{OPENSANDBOX_PORT:env.OPENSANDBOX_PORT,OPENSANDBOX_WORKER_ROUTES:routes},env.OPENSANDBOX_URL)
  // 第三个进程模拟独立 API Pod，只读取当前隔离环境的测试密钥与共享数据库，不接触 Worker 工作盘。
  const key=file=>encodeURIComponent(readFileSync(state+'/'+file,'utf8').trim())
  const origin='http://'+loop+':'+independent
  await launch('serve',{OPENSANDBOX_PORT:String(independent),OPENSANDBOX_TLS_PORT:String(tls),OPENSANDBOX_STATELESS_API:'1',
    OPENSANDBOX_STATE:dir+'/absent',OPENSANDBOX_CONFIG_DIR:state,OPENSANDBOX_WORKER_ROUTES:routes,
    OPENSANDBOX_DATABASE_URL:'postgresql://opensandbox:'+key('pg-user')+'@127.0.0.1:'+env.OPENSANDBOX_PG_PORT+'/opensandbox',
    OPENSANDBOX_REDIS_URL:'redis://:'+key('redis-token')+'@127.0.0.1:'+env.OPENSANDBOX_REDIS_PORT+'/0'},origin)
  const wrong='http://'+loop+':'+other
  await launch('serve',{OPENSANDBOX_PORT:String(other),OPENSANDBOX_WORKER_ROUTES:'{"other-worker":"127.0.0.2"}'},wrong)
  const {client}=await import('./runtime.mjs')
  const tenant=await client()
  const routed=async(path,body)=>{
    const res=await fetch(origin+path,{method:body?'POST':'GET',redirect:'error',signal:AbortSignal.timeout(30000),
      headers:{...tenant.login,'content-type':'application/json'},body:body&&JSON.stringify(body)})
    assert.ok(res.ok,'独立 API 返回 HTTP '+res.status)
    return res.json()
  }
  async function missing(path,body){
    const r=await fetch(wrong+path,{method:body?'POST':'GET',redirect:'error',signal:AbortSignal.timeout(8000),
      headers:{...tenant.login,'content-type':'application/json'},body:body&&JSON.stringify(body)})
    assert.equal(r.status,503)
    const data=await r.json()
    assert.ok(data.reason==='runtime'&&!JSON.stringify(data).includes(worker))
  }
  const before=await tenant.quota()
  await missing('/sandboxes',{templateID:'web'})
  assert.deepEqual(await tenant.quota(),before)
  assert.equal((await tenant.api('/sandboxes')).length,0)
  console.log('PASS 不匹配的路由在创建前拒绝，无实例、无扣额、未回落')
  let box,volume
  try{
    // 客户元数据中的地址不参与选路。
    box=await routed('/sandboxes',{templateID:'web',timeout:120,metadata:{host:loop,node:'other-worker'}})
    const sid=box.sandboxID
    assert.ok((await tenant.ui('sandboxes/'+sid)).sandboxID===sid)
    assert.ok((await routed('/console/sandboxes/'+sid)).sandboxID===sid)
    await missing('/console/sandboxes/'+sid)
    volume=await tenant.ui('volumes',{name:'route-test',sizeMB:16})
    const info=await routed('/console/volumes/'+volume.id)
    assert.equal(info.sizeMB,16)
    assert.equal(info.usedBytes,0)
    await missing('/console/volumes/'+volume.id)
    console.log('PASS 首单、存量会话与卷操作命中指定执行进程，不接受客户地址')
    await portCheck(tenant,box,tls)
    assert.ok(!existsSync(dir+'/absent'))
    console.log('PASS 真实数据域经任期签名的跨地址 Worker 升级通道访问 Guest 端口')
  }finally{
    if(volume)await tenant.ui('volumes/'+volume.id,undefined,'DELETE')
    if(box)await tenant.remove(box.sandboxID)
    await tenant.logout()
  }
  assert.equal(fallback,0)
}finally{
  for(const child of processes.reverse())await stop(child)
  trap.close()
  rmSync(dir,{recursive:true,force:true})
}
