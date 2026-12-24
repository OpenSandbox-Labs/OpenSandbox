// 仅使用脚本生成的命名空间和 MinIO 身份。Docker 内部网络不开放出口，回环端口只做原始字节转发。
import { connect, createServer, isIPv4 } from 'node:net'
import { once } from 'node:events'
import { readFileSync, writeFileSync, unlinkSync, chmodSync, existsSync } from 'node:fs'
import { createHash, randomBytes } from 'node:crypto'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, root, client, request, testReplica, sleep } from './runtime.mjs'
import { verifyStorageUi } from './s3-web.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.ok(isIPv4(env.OPENSANDBOX_S3_IP)&&/^(10\.|172\.(1[6-9]|2[0-9]|3[01])\.|192\.168\.)/.test(env.OPENSANDBOX_S3_IP))
const configPath=join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'s3.json')
const config=JSON.parse(readFileSync(configPath,'utf8'))
assert.equal(config.port,Number(env.OPENSANDBOX_PORT)+2)
const active=new Set()
let deferResponse
const local=createServer(socket=>{
  const other=connect(9000,env.OPENSANDBOX_S3_IP)
  active.add(socket)
  function close(){active.delete(socket);socket.destroy();other.destroy()}
  socket.on('close',close).on('error',close)
  other.on('close',close).on('error',close)
  // 在真实 S3 响应回到服务端前制造一次在途撤权，不生成或改写任何协议数据。
  socket.on('data',()=>{
    if(deferResponse){
      other.pause()
      deferResponse(()=>other.resume())
      deferResponse=null
    }
  })
  socket.pipe(other).pipe(socket)
})
async function online(){local.listen(config.port,'127.0.0.1');await once(local,'listening')}
async function offline(){
  if (!local.listening) return
  for(const socket of active) socket.destroy()
  local.close()
  await once(local,'close')
}

const secretFree=value=>{
  const body=JSON.stringify(value)
  for(const t of Object.values(config.teams))assert.ok(!body.includes(t.secretKey)&&!body.includes(t.accessKey))
  assert.ok(!body.includes('AWS4-HMAC-SHA256')&&!body.includes('"_binding"')&&!body.includes('"_source"'))
}
const digest=data=>createHash('sha256').update(data).digest('hex')
const fail=(job,...statuses)=>assert.rejects(job,e=>statuses.includes(e.status))
const mib=1048576
const path='/home/user/'
const suffix=randomBytes(6).toString('hex')
const user=await client(), other=await client('other'), ops=await client('admin')
const replica=await testReplica()
const quota=await user.quota()
const keys=[],sandboxes=[],volumes=[]
const agent=k=>({'x-api-key':k.secret})
const location=(grant,action,sid=grant.sid)=>'/sandboxes/'+sid+'/s3/'+grant.id+'/'+action
const call=(g,action,body={},headers=user.login)=>request(location(g,action),headers,body)
const issue=opts=>user.ui('s3',{sid:box.sandboxId,bucket:config.teams.demo.bucket,prefix:'spaces/demo/inbox/',access:'readwrite',seconds:3600,budgetBytes:8*mib,...opts})
const current=(sid,headers)=>request('/sandboxes/'+sid+'/s3',headers)
const remove=g=>user.ui('s3/'+g.id,null,'DELETE')
let box,outside

try {
  await online()
  const first=await user.ui('s3')
  secretFree(first)
  assert.deepEqual(first.source,{bucket:config.teams.demo.bucket,prefix:'spaces/demo/',access:'readwrite'})
  assert.deepEqual(first.grants,[])
  const volume=await user.ui('volumes',{name:'s3-'+suffix,sizeMB:16,readOnly:true})
  volumes.push(volume.id)
  const instance=await user.api('/sandboxes',{idleSeconds:360,timeout:600,metadata:{name:'交接实例'},volumeMounts:[{name:volume.id,path:'/mnt/reports'}]})
  sandboxes.push(instance.sandboxID)
  box=await Sandbox.connect(instance.sandboxID,user.opts)
  const sid=box.sandboxId
  outside=await other.api('/sandboxes',{idleSeconds:300})
  const access=await user.ui('keys',{description:'s3-agent',allowSecrets:false})
  keys.push(access.id)
  const headers=agent(access)

  for(const wrong of [{bucket:'not-allowed'},{prefix:'spaces/other/'},{prefix:'spaces/demo/'+'../other/'},{prefix:'spaces/demo/inbox'},{prefix:''}])
    await fail(issue(wrong),403)
  for(const invalid of [{endpoint:'http://127.0.0.1:1'},{port:9000},{access:'admin'},{seconds:0},{budgetBytes:65*mib}])
    await fail(issue(invalid),400)
  await fail(issue({sid:outside.sandboxID}),404)
  await fail(other.ui('s3',{sid:outside.sandboxID,bucket:config.teams.other.bucket,prefix:'spaces/other/inbox/',access:'write',seconds:600,budgetBytes:mib}),403)
  await fail(user.api('/console/s3',{}),401)
  await fail(ops.ui('s3'),404)
  const grant=await issue()
  secretFree(grant)
  await fail(call(grant,'list',{},other.login),404)
  await fail(request(location(grant,'list',outside.sandboxID),other.login,{}),404)
  await fail(call(grant,'list',{},headers),403)
  await fail(user.api(location(grant,'list'),{}),403)
  await fail(other.ui('s3/'+grant.id,null,'DELETE'),404)
  assert.deepEqual(await current(sid,headers),[])
  const page=await call(grant,'list',{limit:1})
  assert.equal(page.items.length,1)
  assert.ok(page.cursor)
  const next=await call(grant,'list',{limit:1,cursor:page.cursor})
  const items=[...page.items,...next.items]
  assert.deepEqual(items.map(v=>v.key).sort(),['large.bin','seed.txt'])
  const seed=items.find(o=>o.key==='seed.txt')
  console.log('PASS 真实 MinIO 分页列表、双工作区、限桶与目录、上游只读策略、密钥和实例范围')

  const target=path+'transfer-'+suffix+'.txt'
  const file={key:'seed.txt',path:target,etag:seed.etag}
  await fail(call(grant,'list',{bucket:'another'}),400)
  for(const key of ['../outside','x/./z','/tmp/a','one//two','%2e%2e/secrets','x\\y'])
    await fail(call(grant,'import',{key,path:target}),400)
  for(const path of ['/etc/hosts','/home/user/../outside','/tmp/volatile'])
    await fail(call(grant,'import',{...file,path}),400)
  await fail(call(grant,'import',{...file,path:'/mnt/reports/forbidden'}),403)
  await box.commands.run('ln -s /tmp linkdir; ln -s /etc/hosts linkfile; dd if=/dev/zero of=huge bs=1048577 count=1')
  await fail(call(grant,'import',{...file,path:path+'linkdir/forbidden'}),403)
  await fail(call(grant,'export',{key:'symlink',path:path+'linkfile'}),403)
  await fail(call(grant,'import',{key:'large.bin',path:target}),413)
  await fail(call(grant,'export',{key:'too-large',path:path+'huge'}),413)
  await fail(call(grant,'import',{...file,etag:'"00000000000000000000000000000000"'}),409)
  await fail(call(grant,'import',{key:'missing',path:target}),404)
  assert.ok(!(await box.files.exists(target)))
  const result=await call(grant,'import',file)
  const input=await box.files.read(target)
  assert.equal(input,'from-object-store')
  assert.equal(result.sha256,digest(input))
  await fail(call(grant,'import',file),409)
  console.log('PASS 拒绝路径穿越、链接、只读卷、超限、过期版本和覆盖，工作盘原子导入及 SHA-256 回读')

  const binary=randomBytes(256*1024+13)
  const source=path+'source.bin'
  await box.files.write(source,binary)
  const name='交接 '+suffix+'/A+B & C.bin'
  const pushed=await call(grant,'export',{path:source,key:name})
  assert.equal(pushed.size,binary.length)
  assert.equal(pushed.sha256,digest(binary))
  await fail(call(grant,'export',{path:target,key:name}),409)
  const remote=(await call(grant,'list')).items.find(v=>v.key===name)
  assert.equal(remote.size,binary.length)
  const copy=path+'copy.bin'
  const pulled=await call(grant,'import',{key:name,path:copy,etag:remote.etag})
  assert.equal(pulled.sha256,digest(binary))
  assert.ok(Buffer.from(await box.files.read(copy,{format:'bytes'})).equals(binary))
  secretFree((await box.commands.run('env')).stdout)
  console.log('PASS 二进制双向交接、中文与保留字符、条件创建拒绝同名对象，凭据未进入沙箱')

  for(const actions of [["files"],["egress"],["files","egress"]]){
    const limited=await user.ui('keys',{description:'s3-'+actions.join('-'),policy:{actions,sandboxID:sid}})
    try{
      if(actions.length===1){
        await fail(issue({access:'read',key:limited.id}),403)
        await fail(current(sid,agent(limited)),403)
      }else{
        const allowed=await issue({access:'read',key:limited.id})
        const delivered=await call(allowed,'import',{...file,path:path+'scoped.txt'},agent(limited))
        assert.equal(delivered.sha256,digest(input))
        await remove(allowed)
      }
    }finally{await user.ui('keys/'+limited.id,null,'DELETE')}
  }
  console.log('PASS 受限 S3 密钥必须同时获得当前实例的出站权限和文件权限')
  const readOnly=await issue({access:'read',key:access.id})
  assert.equal((await current(sid,headers))[0].id,readOnly.id)
  await fail(call(readOnly,'export',{key:'bad',path:source},headers),403)
  await fail(call(readOnly,'list',{},user.login),403)
  const fromAgent=await call(readOnly,'import',{...file,path:path+'agent.txt'},headers)
  assert.equal(fromAgent.sha256,digest(input))
  const changed=await user.ui('keys/'+access.id+'/reset',{})
  await fail(call(readOnly,'list',{},headers),401)
  await fail(call(readOnly,'list',{},agent(changed)),403)
  const writeOnly=await issue({access:'write',key:access.id})
  await fail(call(writeOnly,'list',{},agent(changed)),403)
  await fail(call(writeOnly,'import',file,agent(changed)),403)
  const fromKey=await call(writeOnly,'export',{key:'agent-output',path:target},agent(changed))
  assert.equal(fromKey.sha256,result.sha256)
  await remove(writeOnly)
  await fail(call(writeOnly,'export',{key:'revoked',path:target},agent(changed)),404)
  const expired=await issue({seconds:1})
  await sleep(1100)
  await fail(call(expired,'list'),403,404)
  const pending=await issue({access:'read'})
  const arrived=new Promise(resolve=>{deferResponse=resolve})
  const delayed=call(pending,'import',{...file,path:path+'cancelled'})
  const release=await Promise.race([arrived,delayed])
  assert.equal(typeof release,'function')
  try {await remove(pending)} finally {release()}
  await fail(delayed,403,404)
  assert.ok(!(await box.files.exists(path+'cancelled')))
  console.log('PASS 委托指定 Agent 密钥，分离读写，轮换、撤销和过期后原授权失效，在途撤销不交付文件')

  const tiny=await issue({budgetBytes:Buffer.byteLength(input)})
  const single=await issue({budgetBytes:1})
  await fail(call(single,'import',{...file,path:path+'over-budget'}),429)
  assert.ok(!(await box.files.exists(path+'over-budget')))
  await box.commands.run('touch empty')
  assert.equal((await call(single,'export',{key:'empty',path:path+'empty'})).size,0)
  await fail(call(single,'export',{key:'second',path:path+'empty'}),429)
  assert.equal((await call(grant,'import',{key:'empty',path:path+'empty-copy'})).size,0)
  assert.equal(await box.files.read(path+'empty-copy'),'')
  const transfer=async(origin,key)=>{
    const resp=await fetch(origin+location(tiny,'export'),{headers:{...user.login,'content-type':'application/json'},method:'POST',body:JSON.stringify({key,path:target}),redirect:'error',signal:AbortSignal.timeout(20000)})
    return resp.status
  }
  assert.deepEqual((await Promise.all([transfer(root,'race-a'),transfer(replica,'race-b')])).sort(),[200,429])
  await fail(call(tiny,'import',{...file,path:path+'too-much'}),429)
  assert.equal((await user.ui('s3')).grants.find(g=>g.id===tiny.id).usedBytes,Buffer.byteLength(input))
  assert.equal((await call(grant,'list')).items.filter(v=>v.key.startsWith('race-')).length,1)
  const protectedBox=await request('/sandboxes',user.login,{envVars:{PROTECTED:'test-only'},idleSeconds:180})
  try {
    await fail(issue({sid:protectedBox.sandboxID,key:access.id}),403)
    await fail(request(location(grant,'list',protectedBox.sandboxID),user.login,{}),403)
  } finally {
    await request('/sandboxes/'+protectedBox.sandboxID,user.login,undefined,'DELETE')
  }
  console.log('PASS 双 API 同时传输仅一次取得额度，拒绝借用密钥访问受保护实例')

  await offline()
  await fail(call(grant,'import',{...file,path:path+'offline'}),502)
  assert.ok(!(await box.files.exists(path+'offline')))
  await online()
  const update=cfg=>writeFileSync(configPath,JSON.stringify(cfg),{mode:0o600})
  try {
    const wrong=structuredClone(config)
    wrong.teams.demo.secretKey=randomBytes(24).toString('hex')
    update(wrong)
    await fail(call(grant,'list'),403)
    wrong.teams.demo.prefix='spaces/other/'
    update(wrong)
    await fail(call(grant,'list'),503)
    update({port:config.port,region:config.region,teams:{}})
    chmodSync(configPath,0o644)
    await fail(user.ui('s3'),503)
    chmodSync(configPath,0o600)
    unlinkSync(configPath)
    assert.equal((await user.ui('s3')).source,null)
    await fail(call(grant,'list'),403)
  } finally {
    if(!existsSync(configPath))writeFileSync(configPath,'',{mode:0o600})
    chmodSync(configPath,0o600)
    update(config)
  }
  assert.ok((await call(grant,'list')).items.some(v=>v.key===name))
  const audit=await user.ui('audit?q=s3.')
  assert.ok(audit.some(r=>r.action==='s3.export')&&audit.some(r=>r.action==='s3.revoke'))
  const trace=await user.ui('requests?q=/s3/')
  assert.ok(trace.length)
  secretFree([trace,audit,await user.ui('s3')])
  assert.ok(!JSON.stringify([trace,audit]).includes(suffix))
  console.log('PASS 对象存储断开、上游拒绝、工作区配置重叠或撤除时拒绝传输，恢复后文件一致，审计脱敏')

  await box.kill()
  assert.equal((await user.ui('s3')).grants.length,0)
  const after=await user.api('/sandboxes',{idleSeconds:180,metadata:{name:'交付验收'}})
  sandboxes.push(after.sandboxID)
  box=await Sandbox.connect(after.sandboxID,user.opts)
  const reopened=await issue({access:'read'})
  assert.equal((await call(reopened,'import',{key:name,path:copy})).sha256,digest(binary))
  await remove(reopened)
  console.log('PASS 实例销毁同步撤权，新实例重新授权后可接收已导出的对象')
  await verifyStorageUi({user,box})
} finally {
  await offline()
  for(const sid of sandboxes) await user.remove(sid)
  for(const id of keys) await user.ui('keys/'+id,null,'DELETE')
  for(const id of volumes) await user.ui('volumes/'+id,null,'DELETE')
  if(outside)await other.remove(outside.sandboxID)
  const final=await user.quota()
  for(const key of ['sessions','active','volumes','volumeMB','keys'])assert.equal(final[key],quota[key],key)
  await Promise.all([user.logout(),other.logout(),ops.logout()])
}
