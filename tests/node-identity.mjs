// 本机隔离库内启动第二个真实 Worker。旁路转发器仅在内存中保留最后一次签名请求。
import {assert,client,root,until} from './runtime.mjs'
import {spawn} from 'node:child_process'
import {generateKeyPairSync,randomBytes,sign} from 'node:crypto'
import {mkdtempSync,rmSync,readFileSync,writeFileSync} from 'node:fs'
import {createServer} from 'node:http'
import {once} from 'node:events'
import {resolve} from 'node:path'

const env=process.env,ns=env.OPENSANDBOX_NAMESPACE
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR||'local','local')
const state=resolve(env.OPENSANDBOX_STATE),dir=mkdtempSync(state+'/identity-')
const node='signed-'+randomBytes(6).toString('hex'),path='workers/identities'
const key=generateKeyPairSync('ed25519')
const publicKey=key.publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('hex')
async function listen(server){
  server.listen(0,'127.0.0.1')
  await once(server,'listening')
  return server.address().port
}
async function send(body,sig){
  return (await fetch(root+'/internal/node-lease',{method:'POST',body,headers:{'x-opensandbox-signature':sig},redirect:'error'})).status
}
let last,worker,admin,viewer,active=false
const proxy=createServer(async(req,res)=>{
  const chunks=[]
  for await(const chunk of req)chunks.push(chunk)
  const body=Buffer.concat(chunks),sig=req.headers['x-opensandbox-signature']
  const status=await send(body,sig).catch(()=>502)
  if(status===200)last={body,sig}
  res.writeHead(status).end()
})
try{
  for(const file of ['session.key','worker.key','pg-user','redis-token'])writeFileSync(dir+"/"+file,readFileSync(state+"/"+file),{mode:0o600})
  writeFileSync(dir+'/node.pem',key.privateKey.export({type:'pkcs8',format:'pem'}),{mode:0o600})
  const registry='http://127.0.0.1:'+await listen(proxy)
  const probe=createServer(),port=await listen(probe)
  await new Promise(done=>probe.close(done))
  admin=await client('admin')
  viewer=await client('viewer')
  const body={pool:'pool-local',port,publicKey}
  await assert.rejects(viewer.ui(path+'/'+node,body,'PUT'),e=>e.status===403)
  await admin.ui(path+'/'+node,body,'PUT')
  active=true
  await assert.rejects(admin.ui(path+'/'+node+'-other',body,'PUT'),e=>e.status===409)
  worker=spawn('target/debug/opensandbox',['worker'],{env:{...env,OPENSANDBOX_NODE:node,OPENSANDBOX_CONFIG_DIR:dir,OPENSANDBOX_REGISTRY_URL:registry,OPENSANDBOX_WORKER_PORT:String(port)},stdio:'inherit'})
  const row=async()=> (await admin.ui(path)).find(r=>r.node===node)
  const first=await until(async()=>{
    assert.equal(worker.exitCode,null,'签名 Worker 提前退出')
    const r=await row()
    return last&&r.lastMs&&r
  },'节点主动注册')
  await until(async()=> (await row()).lastMs>first.lastMs,'节点续租')
  const ready=await (await fetch('http://127.0.0.1:'+port+'/readyz')).json()
  assert.equal(ready.node,node)
  assert.equal(await send(last.body,last.sig),403)
  const forged=Buffer.from(JSON.stringify({...JSON.parse(last.body),ms:Date.now()+1}))
  assert.equal(await send(forged,sign(null,forged,generateKeyPairSync('ed25519').privateKey).toString('hex')),403)
  await admin.ui(path+'/'+node,{},'DELETE')
  active=false
  assert.ok((await row()).revoked)
  const fresh=Buffer.from(JSON.stringify({...JSON.parse(last.body),ms:Date.now()+10}))
  assert.equal(await send(fresh,sign(null,fresh,key.privateKey).toString('hex')),403)
  await until(()=>worker.exitCode!==null,'撤销后退出',10)
  await assert.rejects(admin.ui(path+'/'+node,body,'PUT'),e=>e.status===409)
  console.log('Worker 主动注册、续租、权限、公钥唯一、拒绝重放与冒名、撤销退出通过')
}finally{
  if(worker?.exitCode===null)worker.kill('SIGTERM')
  proxy.close()
  if(active)await admin.ui(path+'/'+node,{},'DELETE')
  await viewer?.logout()
  await admin?.logout()
  rmSync(dir,{recursive:true,force:true})
}
