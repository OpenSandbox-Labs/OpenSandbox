// 演练凭据只写进本次创建的私有目录，不打印请求正文、环境变量或令牌。
import {readFileSync, writeFileSync, unlinkSync} from 'node:fs'
import {createHash, randomBytes} from 'node:crypto'
import {assert, client, request, root, until} from './runtime.mjs'

const [, , phase, dir] = process.argv
assert.match(dir, /^\/tmp\/opensandbox-dr\.[a-zA-Z0-9]{8}$/)
assert.equal(root, 'http://127.0.0.1:21287')
assert.equal(process.env.OPENSANDBOX_STATE, dir+(phase==='verify'?'/restore':'/source'))
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
const save=(key,value)=>writeFileSync(dir+'/'+key,JSON.stringify(value),{mode:0o600})
const read=key=>JSON.parse(readFileSync(dir+'/'+key))
const sha=value=>createHash('sha256').update(value).digest('hex')
const proof=phase==='seed'?{}:read('proof')
const path='/sandboxes/'+proof.sid
const tool='/console'+path+'/tool'
const replay=login=>request('/sandboxes',{...login,'idempotency-key':'recovery-01'},proof.body)

async function status(path, expected, headers={}, body){
  const res=await fetch(root+path,{
    headers:{...headers,'content-type':'application/json'}, method:body?'POST':'GET',
    body:JSON.stringify(body),signal:AbortSignal.timeout(12000),redirect:'error'
  })
  assert.equal(res.status,expected,phase+' '+path+' HTTP '+res.status)
  const data=await res.json()
  return {reason:data.reason,rid:res.headers.get('x-request-id')}
}
async function one(user,active=1){
  const quota=await user.quota()
  assert.equal(quota.sessions,1)
  assert.equal(quota.active,active)
  assert.equal(quota.cpuCount,active)
  assert.equal(quota.concurrency,0)
  assert.equal(quota.volumes,1)
  if(['seed','redis-up','pg-up'].includes(phase)) assert.equal(quota.coresPerMinute,1)
  assert.equal(quota.snapshots,0)
  const events=(await user.ui('events')).filter(e=>e.sid===proof.sid)
  assert.equal(events.filter(e=>e.action==='scheduled').length,1)
  if(proof.rid){
    const unknown=events.filter(e=>e.action==='outcome_unknown')
    assert.equal(unknown.length,1)
    assert.equal(unknown[0].rid,proof.rid)
  }
}
async function journal(user){
  const out=await request(tool,user.login,{type:'shell',code:'cat journal /mnt/dr/records'})
  assert.equal(out.exitCode,0)
  assert.equal(Buffer.from(out.stdout,'base64').toString(),'started\nsettled\n')
}
async function space(low){
  const admin=await client('admin')
  await until(async()=>{
    const nodes=(await admin.ui('pools')).flatMap(pool=>pool.nodes)
    assert.equal(nodes.length,1)
    return nodes[0].online && nodes[0].health.storageTotal===(low?64:1024)*1024*1024
  },'节点磁盘水位')
  await admin.logout()
}

switch(phase){
  case 'seed': {
    const user=await client()
    const marker=randomBytes(24).toString('hex')
    const secret=await user.ui('secrets',{name:'backup-token',value:marker})
    proof.hash=sha(marker)
    const volume=await user.ui('volumes',{name:'proof-volume',sizeMB:16})
    proof.body={timeout:600,idleSeconds:300,cpuCount:1,secrets:{DR_MARKER:secret.id},
      volumeMounts:[{name:volume.id,path:'/mnt/dr'}]}
    const created=await replay(user.login)
    proof.sid=created.sandboxID
    proof.instance=(await request('/readyz')).instance
    const envd={'x-access-token':created.envdAccessToken,'e2b-sandbox-id':proof.sid}
    await status('/health',200,envd)
    await one(user)
    const {ticket}=await user.api('/ops/tickets',{})
    save('tokens',{envd,login:user.login,ticket})
    save('proof',proof)
    break
  }
  case 'redis-down':
  case 'pg-down': {
    const key=readFileSync(process.env.OPENSANDBOX_STATE+'/demo.key','utf8').trim()
    const start=Date.now()
    await Promise.all([
      status('/healthz',200),status('/readyz',503),
      status('/sandboxes',503,{'x-api-key':key,'idempotency-key':phase},{})
    ])
    if(phase==='pg-down'){
      await until(async()=>{
        try { await fetch('http://127.0.0.1:21290/readyz',{signal:AbortSignal.timeout(900)});return false }
        catch(e){ return e.cause?.code==='ECONNREFUSED' }
      },'租约失效后 Worker 退出')
    }
    console.log(`PASS ${phase} 存活 200、就绪和创建 503，${Date.now()-start} ms`)
    break
  }
  case 'redis-up': {
    await until(async()=>request('/readyz').then(v=>v.instance===proof.instance,()=>false),'API 恢复')
    const {login,ticket,envd}=read('tokens')
    unlinkSync(dir+'/tokens')
    await status('/console/me',401,login)
    await status('/ops/login',401,{'x-opensandbox-ticket':ticket},{})
    await status('/health',404,envd)
    const user=await client()
    assert.equal((await replay(user.login)).sandboxID,proof.sid)
    await one(user)
    await user.logout()
    break
  }
  case 'inflight': {
    const user=await client()
    // 客体先写入再等待，断库后无论是否执行完毕，Worker 均不能重放该写入。
    const result=await status(tool,503,user.login,{type:'shell',code:'echo settled >> /mnt/dr/records; echo started >> journal; sleep 8'})
    assert.ok(result.rid)
    proof.rid=result.rid
    save('proof',proof)
    break
  }
  case 'pg-no-worker': {
    await status('/healthz',200)
    await status('/readyz',503)
    const key=readFileSync(process.env.OPENSANDBOX_STATE+'/demo.key','utf8').trim()
    const result=await status('/sandboxes',503,{'x-api-key':key},{})
    assert.equal(result.reason,'capacity')
    console.log('PASS PG 恢复后旧心跳失效，Worker 接管前拒绝调度')
    break
  }
  case 'pg-up': {
    const user=await client()
    assert.equal((await request('/readyz')).instance,proof.instance)
    assert.equal((await replay(user.login)).sandboxID,proof.sid)
    await one(user)
    await journal(user)
    await user.logout()
    break
  }
  case 'disk': {
    const user=await client()
    await space(true)
    await status('/readyz',200)
    for(const op of ['snapshots','pause']){
      const result=await status(path+'/'+op,503,user.login,{})
      assert.equal(result.reason,'storage')
    }
    const result=await status('/sandboxes',503,user.login,{})
    assert.equal(result.reason,'capacity')
    await one(user)
    await journal(user)
    await user.logout()
    console.log('PASS 64 MiB 状态盘拒绝快照、暂停和新建，原实例可用，无残留快照')
    break
  }
  case 'pause': {
    const user=await client()
    await space(false)
    await request(path+'/pause',user.login,{})
    assert.equal((await request(path,user.login)).state,'paused')
    await one(user,0)
    await user.logout()
    break
  }
  case 'after': {
    const user=await client()
    const team=await user.ui('teams',{name:'after-backup'})
    proof.excluded=team.id
    assert.ok((await user.ui('me')).teams.some(t=>t.id===proof.excluded))
    save('proof',proof)
    await user.logout()
    break
  }
  case 'verify': {
    const user=await client()
    assert.ok(proof.excluded && !(await user.ui('me')).teams.some(t=>t.id===proof.excluded))
    assert.equal((await request(path,user.login)).state,'paused')
    await one(user,0)
    await request(path+'/resume',user.login,{})
    await journal(user)
    await one(user)
    await request(path,user.login,undefined,'DELETE')
    // 新实例必须重新从 PG 解密密文，单靠恢复内存中的旧环境变量不能证明密钥匹配。
    const fresh=await request('/sandboxes',user.login,proof.body)
    const result=await user.ui('sandboxes/'+fresh.sandboxID+'/tool',{type:'shell',code:'printf %s "$DR_MARKER"'})
    assert.equal(result.exitCode,0)
    assert.ok(sha(Buffer.from(result.stdout,'base64'))===proof.hash,'凭据未正确恢复')
    await request('/sandboxes/'+fresh.sandboxID,user.login,undefined,'DELETE')
    assert.equal((await user.quota()).sessions,0)
    await user.logout()
    console.log('PASS 检查点、持久卷、写入记录、未知结果和密文恢复，备份后的新增工作区未恢复')
    break
  }
  default: throw new Error('未知演练阶段')
}
