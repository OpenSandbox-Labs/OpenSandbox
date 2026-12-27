// 只用当前独立验收空间和两份已核实身份的回环 API。TLS 证书不加入宿主信任链。
import {execFileSync} from 'node:child_process'
import {randomBytes} from 'node:crypto'
import {readFileSync,unlinkSync} from 'node:fs'
import {get} from 'node:https'
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,request,root,until,testReplica} from './runtime.mjs'
import {verifyKeyUi} from './keys-ui.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const run=state+'/runs/'+ns,second=await testReplica()
const [alice,bob]=await Promise.all([client(),client('other')])
const boxes=new Set(),keys=new Set(),snapshots=new Set()
const headers=k=>({'x-api-key':k.secret})
const options=k=>({...alice.opts,apiKey:k.secret})
const denied=(promise,status=403)=>assert.rejects(promise,e=>e.status===status)
const call=(k,path,b,method)=>request(path,headers(k),b,method)
const path=sid=>'/sandboxes/'+sid
const remove=sid=>request(path(sid),alice.login,undefined,'DELETE',[404])
const connect=(k,sid)=>call(k,path(sid)+'/connect',{timeout:6000})
const envd=(s,sid=s.sandboxID)=>({'e2b-sandbox-id':sid,'x-access-token':s.envdAccessToken})
const traffic=s=>({'e2b-sandbox-id':s.sandboxID,'e2b-traffic-access-token':s.trafficAccessToken})
const noTokens=r=>assert.ok(!('envdAccessToken' in r)&&!('trafficAccessToken' in r))
const disabled=s=>denied(request('/health',envd(s)),404)
const patch=(k,b)=>alice.ui('keys/'+k.id,b,'PATCH')
const revoke=k=>alice.ui('keys/'+k.id,null,'DELETE')
const debug=(sid,seconds)=>alice.ui('sandboxes/'+sid+'/debug-key',{seconds})
const policy=(sandboxID,...actions)=>({sandboxID,actions})
async function issue(policy,extra={}){
  const r=await alice.ui('keys',{description:'验收权限',policy,...extra})
  assert.ok(r.secret?.startsWith('e2b_')&&r.id&&!r._digest&&!r._grant)
  keys.add(r.id)
  return r
}
async function create(k,b){
  const r=await call(k,'/sandboxes',{timeout:300,autoPause:false,...b})
  boxes.add(r.sandboxID)
  return r
}

// 以另一个 API 进程建立空闲命令流，撤权后须主动 EOF，不能等下一次 Guest 输出。
async function closeStream(s,change){
  const payload=Buffer.from(JSON.stringify({process:{cmd:'/bin/bash',args:['-c','sleep 12']}}))
  const head=Buffer.alloc(5)
  head.writeUInt32BE(payload.length,1)
  const r=await fetch(second+'/process.Process/Start',{method:'POST',
    headers:{...envd(s),'content-type':'application/connect+json','connect-protocol-version':'1'},
    body:Buffer.concat([head,payload]),signal:AbortSignal.timeout(9000),redirect:'error'})
  assert.equal(r.status,200)
  const reader=r.body.getReader()
  const first=await reader.read()
  assert.ok(!first.done&&Buffer.from(first.value).includes('"pid"'))
  await change()
  const start=Date.now()
  assert.ok((await reader.read()).done,'撤权后仍在发送命令内容')
  assert.ok(Date.now()-start<5500,'空闲连接未及时回收')
  await disabled(s)
}

const host=ns.replaceAll('_','-')+'.keys.test'
let domain,certificate
async function bind(){
  const name='*.'+host
  execFileSync('openssl',['req','-x509','-newkey','rsa:2048','-nodes','-keyout','keys.key','-out','keys.pem',
    '-days','1','-subj','/CN='+name,'-addext','subjectAltName=DNS:'+name],{cwd:run,stdio:'ignore'})
  certificate=readFileSync(run+'/keys.pem','utf8')
  const privateKey=readFileSync(run+'/keys.key','utf8')
  for(const f of ['keys.key','keys.pem'])unlinkSync(run+'/'+f)
  domain=await alice.ui('domains',{name,tls:'1.3',certificate,privateKey})
}
function preview(s,port=8000,sid=s.sandboxID){
  const servername=port+'-'+sid+'.'+host
  return new Promise((resolve,reject)=>{
    get({hostname:'127.0.0.1',port:Number(process.env.OPENSANDBOX_TLS_PORT),servername,ca:certificate,agent:false,
      headers:{host:servername+':'+process.env.OPENSANDBOX_TLS_PORT,...traffic(s)},signal:AbortSignal.timeout(5000)},r=>{
      let text=''
      r.on('data',d=>text+=d)
      r.on('end',()=>resolve({status:r.statusCode,text,cache:r.headers['cache-control']}))
      r.on('error',reject)
    }).on('error',reject)
  })
}

try{
  const legacy=await issue()
  const lifecycle=await issue({actions:['read','lifecycle'],templateID:'base'})
  await denied(call(lifecycle,'/sandboxes',{templateID:'web'}))
  await denied(call(lifecycle,'/sandboxes',{templateID:'base',firstCommand:{cmd:'true'}}))
  const base=await create(lifecycle,{templateID:'base:latest'})
  noTokens(base)
  const a=base.sandboxID
  const secret=randomBytes(24).toString('hex')
  const protectedBox=await create(legacy,{envVars:{KEY_TEST:secret}})
  const protectedID=protectedBox.sandboxID
  const read=await issue({actions:['read']})
  const listing=await call(read,'/v2/sandboxes')
  assert.ok(listing.some(s=>s.sandboxID===a)&&!JSON.stringify(listing).includes(secret))
  listing.forEach(noTokens)
  noTokens(await call(read,'/v2'+path(a)))
  await call(read,path(a)+'/metrics')
  for(const [route,body,method] of [
    ['/ops'],['/metrics'],['/snapshots'],['/sandboxes',{}],[path(a),{},'PATCH'],[path(a),undefined,'DELETE'],
    [path(a)+'/commands'],...['connect','resume','pause','snapshots','fork'].map(op=>['/v2'+path(a)+'/'+op,{}])
  ])await denied(call(read,route,body,method))
  await denied(patch(read,{allowSecrets:true}),400)
  await denied(debug(protectedID,60))
  await denied(connect(lifecycle,protectedID))
  await denied(call(lifecycle,'/sandboxes',{secrets:{S:'unknown'}}))
  await denied(bob.ui('sandboxes/'+a+'/debug-key',{seconds:60}),404)
  await denied(bob.ui('keys',{policy:policy(a,'read')}),404)
  for(const invalid of [null,{actions:[]},{actions:['root']},{actions:['read'],unknown:true},
    {actions:['read'],sandboxID:null},{actions:['execute'],templateID:''},
    {actions:['preview']},{actions:['preview'],previewPorts:[0]}, {...policy(a,'read'),templateID:'base'}])
    await denied(issue(invalid),400)
  await denied(alice.ui('keys',{scopes:['read']}),400)
  await denied(alice.remove(protectedID))
  await remove(protectedID)
  boxes.delete(protectedID)
  console.log('PASS 元数据只读、模板授权创建、受保护环境限制、跨工作区与无效策略拒绝')

  await bind()
  const web=await create(legacy,{templateID:'web',network:{allowedPorts:[8000,8001]}})
  const b=web.sandboxID
  const execute=await issue(policy(a,'read','execute'))
  const file=await issue(policy(a,'files'))
  const allowed=await call(execute,'/v2/sandboxes?limit=1')
  assert.deepEqual(allowed.map(r=>r.sandboxID),[a])
  assert.deepEqual((await call(lifecycle,'/sandboxes')).map(r=>r.sandboxID),[a])
  await denied(connect(lifecycle,b))
  await denied(connect(execute,b))
  await denied(call(execute,'/sandboxes',{}))
  const before=(await alice.api(path(a))).deadline
  const agent=await Sandbox.connect(a,options(execute))
  assert.equal((await agent.commands.run('printf key-ok')).stdout,'key-ok')
  const io=await Sandbox.connect(a,options(file))
  await io.files.write('/home/user/key.txt','file-ok')
  assert.equal(await io.files.read('/home/user/key.txt'),'file-ok')
  assert.equal((await alice.api(path(a))).deadline,before)
  const x=await connect(execute,a),f=await connect(file,a)
  assert.ok(x.envdAccessToken&&x.trafficAccessToken&&f.envdAccessToken&&!f.trafficAccessToken)
  await request('/contexts',traffic(x))
  await denied(request('/files?path=/home/user/key.txt',envd(x)))
  await denied(request('/filesystem.Filesystem/ListDir',envd(x),{path:'/home/user'}))
  await denied(request('/process.Process/List',envd(f),{}))
  await denied(request('/execute',envd(f),{language:'js',code:'1+1'}))
  await denied(request('/contexts',envd(f)))
  await denied(request('/health',envd(x,b)),404)
  console.log('PASS 原版 E2B SDK 执行与文件读写、模板及实例分页过滤、接口互斥与连接不续期')

  const view=await issue({...policy(b,'preview'),previewPorts:[8000]})
  const p=await connect(view,b)
  assert.ok(!p.envdAccessToken&&p.trafficAccessToken)
  await denied(request('/contexts',traffic(p)))
  const response=await until(()=>preview(p).catch(()=>null),'TLS 预览域名生效')
  assert.equal(response.status,200)
  assert.ok(response.text.includes('OpenSandbox')&&response.cache==='no-store')
  assert.equal((await preview(p,8001)).status,403)
  assert.equal((await preview(p,8000,a)).status,404)
  assert.equal((await preview(x)).status,403)
  await patch(view,{enabled:false})
  assert.equal((await preview(p)).status,404)
  console.log('PASS 真实 TLS 预览只读、固定实例和端口、拒绝执行令牌转预览及停用后访问')

  await patch(execute,{description:'修改说明',policy:policy(a,'execute','read')})
  await request('/health',envd(x))
  const timed=await issue(policy(a,'files'),{expiresAt:Date.now()/1000+2})
  const timedToken=await connect(timed,a)
  await closeStream(x,()=>patch(execute,{policy:policy(a,'read')}))
  await patch(execute,{policy:policy(a,'read','execute')})
  await disabled(x)
  const original=await connect(execute,a)
  let rotated
  await closeStream(original,async()=>{rotated=await alice.ui('keys/'+execute.id+'/reset',{})})
  assert.ok(rotated.id===execute.id&&rotated.createdBy===execute.createdBy&&rotated.secret!==execute.secret)
  await denied(connect(execute,a),401)
  const replacement=await connect(rotated,a)
  await patch(rotated,{mode:'deny',cidrs:['127.0.0.1']})
  await denied(connect(rotated,a))
  await disabled(replacement)
  await patch(rotated,{mode:'all'})
  await disabled(replacement)
  const active=await connect(rotated,a)
  await closeStream(active,()=>patch(rotated,{enabled:false}))
  await denied(connect(rotated,a),401)
  await disabled(timedToken)
  await denied(connect(timed,a),401)
  console.log('PASS 跨副本实时撤回空闲长流、改备注保留授权、收窄再放开、来源限制、轮换与禁用')

  await denied(debug(a,3601),400)
  const temp=await debug(a,30)
  assert.ok(temp.debug&&temp.policy.sandboxID===a&&temp.expiresAt-temp.createdAt<=31)
  await denied(patch(temp,{expiresAt:null}))
  await denied(patch(temp,{policy:policy(b,'read')}))
  await denied(alice.ui('keys/'+temp.id+'/reset',{}))
  await denied(connect(temp,b))
  await denied(call(temp,path(a)+'/timeout',{timeout:600}))
  const session=await connect(temp,a)
  await closeStream(session,()=>revoke(temp))
  await denied(connect(temp,a),401)
  const expiring=await debug(a,2)
  const short=await connect(expiring,a)
  await closeStream(short,async()=>{})
  await denied(connect(expiring,a),401)
  await verifyKeyUi(alice,a)
  console.log('PASS 临时调试限定单实例、有效期和权限，主动撤销与自然到期均回收连接')

  const snapKey=await issue(policy(a,'snapshots'))
  const snap=await call(snapKey,path(a)+'/snapshots',{})
  snapshots.add(snap.id)
  const extra=await call(legacy,path(b)+'/snapshots',{})
  snapshots.add(extra.id)
  assert.deepEqual((await call(snapKey,'/snapshots?limit=1')).map(s=>s.id),[snap.id])
  await denied(call(snapKey,'/templates/'+extra.id,undefined,'DELETE'))
  await denied(call(snapKey,path(b)+'/snapshots',{}))
  await denied(call(snapKey,path(a)+'/fork',{}))
  await denied(call(snapKey,path(a)+'/lineage'))
  await denied(call(read,path(a)+'/lineage'))
  const unbound=await issue({actions:['lifecycle']})
  await denied(call(unbound,'/sandboxes',{templateID:snap.id}))
  await call(snapKey,'/snapshots/'+snap.id,undefined,'DELETE')
  snapshots.delete(snap.id)
  await call(lifecycle,path(a)+'/pause',{})
  await denied(connect(file,a),409)
  await denied(request('/files?path=/home/user/key.txt',envd(f)),409)
  assert.equal((await alice.api(path(a))).state,'paused')
  noTokens(await call(lifecycle,path(a)+'/resume',{}))
  const cleanup=await debug(a,180)
  await call(lifecycle,path(a),undefined,'DELETE')
  boxes.delete(a)
  assert.ok(!(await alice.ui('keys')).some(r=>r.id===cleanup.id||r.secret||r._digest||r._grant))
  await denied(call(cleanup,'/sandboxes'),401)
  console.log('PASS 快照创建、删除与分页隔离，恢复独立鉴权，禁越权唤醒，释放同步销毁调试密钥')
}finally{
  for(const id of boxes)await remove(id)
  for(const id of snapshots)await alice.api('/snapshots/'+id,undefined,'DELETE',{},[404])
  if(domain)await alice.ui('domains/'+domain.id,null,'DELETE')
  for(const id of keys)await revoke({id})
  await Promise.all([alice.logout(),bob.logout()])
}
