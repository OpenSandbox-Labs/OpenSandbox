// 两代镜像写入不同内容，确保缓存命中时实际挂载了新制品。
import {promisify} from 'node:util'
import {execFile,execFileSync} from 'node:child_process'
import {randomBytes} from 'node:crypto'
import {mkdirSync,mkdtempSync,rmSync,writeFileSync} from 'node:fs'
import {join} from 'node:path'
import {assert,client,request,save,testReplica,until} from './runtime.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR||'local','local')
const [owner,admin]=await Promise.all([client(),client('admin')])
const team=(await owner.ui('me')).team
const name='version-'+randomBytes(5).toString('hex')
const tmp=mkdtempSync(join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'version-'))
const approved=[],exec=promisify(execFile)
const opensandbox=args=>execFileSync('./target/debug/opensandbox',args,{encoding:'utf8',timeout:30000}).trim()
async function publish(tag){
  const src=join(tmp,tag),layout=src+'-oci'
  mkdirSync(join(src,'app'),{recursive:true})
  writeFileSync(join(src,'app','proof'),name+tag)
  const digest=opensandbox(['oci-pack',src,layout])
  await admin.ui('artifacts',{name:name+tag,team,digest})
  approved.push(digest)
  opensandbox(['oci-import',team,digest,layout])
  return digest
}
let path,sid
try{
  const first=await publish('v1'),second=await publish('v2')
  const old=await owner.ui('templates',{name,cpuCount:0.5,artifactDigest:first})
  path='templates/'+old.id
  assert.equal(old.status,'ready',old.lastError)
  const cache=path+'/image-cache'
  const rule={expectedBuild:old.build,mode:'replicas',replicas:1,poolID:''}
  const ready=(build,digest)=>until(async()=>{
    const r=await owner.ui(cache)
    assert.equal(r.mode,'replicas')
    assert.equal(r.build,build)
    assert.equal(r.digest,digest)
    return r.desired===1&&r.ready===1
  },'预热当前版本',60)
  await owner.ui(cache,rule)
  await ready(old.build,first)
  // 两个 API 同时退出，保留 Worker 和共享库，复用原登录态且不重新提交规则。
  const other={...env,OPENSANDBOX_PORT:env.OPENSANDBOX_SECOND_PORT,OPENSANDBOX_TLS_PORT:'0'}
  await testReplica()
  const before=(await request('/readyz')).instance
  await exec('./target/debug/opensandbox',['api-down'],{env:other})
  await exec('./target/debug/opensandbox',['api-down'])
  await exec('./target/debug/opensandbox',['api-up'])
  await exec('./target/debug/opensandbox',['api-up'],{env:other})
  await testReplica()
  assert.notEqual((await request('/readyz')).instance,before)
  await ready(old.build,first)
  const next=await owner.ui(path,{artifactDigest:second,imageDigest:old.imageDigest},'PATCH')
  assert.equal(next.status,'ready',next.lastError)
  assert.notEqual(next.build,old.build)
  const conflict=e=>e.status===409
  await assert.rejects(owner.ui(cache,{...rule,mode:'all'}),conflict)
  await assert.rejects(owner.ui(cache,{expectedBuild:old.build},'DELETE'),conflict)
  await assert.rejects(owner.api('/sandboxes',{templateID:old.id,expectedArtifactDigest:first}),conflict)
  await ready(next.build,second)
  const box=await owner.api('/sandboxes',{templateID:old.id,expectedArtifactDigest:second,timeout:180})
  sid=box.sandboxID
  assert.equal(box.startup.imageCache,'hit')
  const proof=await owner.ui('sandboxes/'+sid+'/tool',{type:'shell',code:'cat /app/proof'})
  assert.equal(proof.exitCode,0)
  assert.equal(Buffer.from(proof.stdout,'base64').toString(),name+'v2')
  save('image-version',{old:old.build,current:next.build,cache:box.startup.imageCache,stale:[409,409,409]})
  console.log('PASS 双 API 重启保留预热策略、发布自动跟随、旧规则修改与删除及旧摘要创建均拒绝、新实例命中新内容')
}finally{
  if(sid)await owner.remove(sid)
  if(path)await owner.ui(path,undefined,'DELETE')
  for(const digest of approved)await admin.ui('artifacts',{team,digest},'DELETE')
  rmSync(tmp,{recursive:true,force:true})
  await Promise.all([owner.logout(),admin.logout()])
}
