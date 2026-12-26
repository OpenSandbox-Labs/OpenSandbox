import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { readFileSync, openSync, closeSync, readSync, mkdtempSync, rmSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { assert, client, until } from './runtime.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client(), other = await client('other'), admin = await client('admin'), viewer = await client('viewer')
const tmp = mkdtempSync(join(env.OPENSANDBOX_STATE, 'registry-'))
const global = 'import-policy', team = global+'?team=demo'
const path = 'template-imports', uploads = path+'/uploads'
const defaults = {enabled:true, registries:['docker.io','ghcr.io'], uploadGiB:10, expandedGiB:30, concurrency:2, daily:10, minFreeGiB:5}
const put = (scope, rules) => admin.ui(scope, rules, 'PUT')
const reset = scope => admin.ui(scope, undefined, 'DELETE')
const start = (name, size=10) => owner.ui(uploads,{name,size})
const abort = (user,id) => user.ui(uploads+'/'+id,undefined,'DELETE')
const complete = (user,id,etags) => user.ui(uploads+'/'+id+'/complete',{etags})
const reject = (fn,...codes) => assert.rejects(fn,e=>codes.includes(e.status))

// docker-save 使用未压缩的层，归档本身必须越过旧的 256 MiB 请求上限。
function archive() {
  execFileSync('bash',['-ec',`
    mkdir -p tree/{bin,home/user,etc,dev/pts,proc,tmp,mnt/live,usr/bin}
    cp /usr/bin/busybox tree/bin
    ln -s busybox tree/bin/sh
    truncate -s 257M tree/proof.bin
    chmod -R a+rX tree
    tar -C tree -cf layer.tar .
    umoci init --layout oci
    umoci new --image oci:runtime
    umoci raw add-layer --image oci:runtime layer.tar
    skopeo copy --quiet oci:oci:runtime docker-archive:image.tar:localhost/large:latest
  `],{cwd:tmp})
  return join(tmp,'image.tar')
}
async function send(url,bytes) {
  assert.equal(new URL(url).origin,env.OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT)
  const res = await fetch(url,{method:'PUT',body:bytes,redirect:'error',signal:AbortSignal.timeout(60000)})
  assert.equal(res.status,200)
  const tag = res.headers.get('etag')
  assert.ok(tag)
  return tag
}
try {
  assert.deepEqual(await admin.ui(global),defaults)
  assert.equal((await owner.ui(path)).multipart,true)
  await reject(()=>viewer.ui(global,{enabled:false},'PUT'),403)
  for(const invalid of [{uploadGiB:151},{daily:0},{registries:['https://invalid']},{enabled:1},{unknown:true}])
    await reject(()=>put(global,invalid),400)
  await put(global,{enabled:false,uploadGiB:1})
  await reject(()=>start('disabled'),409)
  await put(team,{enabled:true,concurrency:1})
  assert.deepEqual((await owner.ui(path)).policy,{...defaults,uploadGiB:1,concurrency:1})
  assert.equal((await other.ui(path)).policy.enabled,false)
  await put(global,{uploadGiB:1,registries:['ghcr.io']})
  assert.deepEqual((await owner.ui(path)).registries,['ghcr.io'])
  await reject(()=>owner.ui(path,{name:'blocked',image:'docker.io/library/alpine:latest'}),400)
  await reject(()=>start('oversize',2**30+1),413)
  console.log('PASS 管理权限、默认值、全局禁用、工作区覆盖、动态继承、仓库与大小限制')

  const race = await Promise.allSettled([start('first'),start('second')])
  assert.deepEqual(race.map(r=>r.reason?.status||200).sort(),[200,409])
  const pending = race.find(r=>r.status==='fulfilled').value
  const short = await fetch(pending.urls[0],{method:'PUT',body:Buffer.alloc(9)})
  assert.equal(short.status,403)
  const tag = await send(pending.urls[0],Buffer.alloc(10))
  await reject(()=>abort(other,pending.id),403,404)
  await reject(()=>complete(other,pending.id,[tag]),403,404)
  await reject(()=>complete(owner,pending.id,['bad']),400,409)
  await put(team,{enabled:false})
  await reject(()=>complete(owner,pending.id,[tag]),403,409)
  await abort(owner,pending.id)
  await reject(()=>owner.ui(path+'/'+pending.id),404)
  await put(team,{daily:1})
  await reject(()=>start('daily'),409)
  await reset(team)
  assert.deepEqual((await owner.ui(path)).policy,await admin.ui(global))
  await reset(global)
  assert.deepEqual((await owner.ui(path)).policy,defaults)
  console.log('PASS 并发抢占、跨租户拒绝、错误 ETag、上传中停用、撤销、每日额度及策略重置')

  // 只回拨当前临时空间中的单个会话，验证真实 Worker 撤销未完成的分片。
  const stale=await start('expired')
  const staleTag=await send(stale.urls[0],Buffer.alloc(10))
  assert.match(stale.id,/^[a-zA-Z0-9_-]+$/)
  execFileSync('psql',['-XqAt','-v','ON_ERROR_STOP=1','-h','127.0.0.1','-p',env.OPENSANDBOX_PG_PORT||'15432','-U','opensandbox','opensandbox'],{
    input:`UPDATE ${env.OPENSANDBOX_NAMESPACE}.image_imports SET created=created-3700 WHERE id='${stale.id}'`,
    env:{PATH:env.PATH,PGPASSWORD:readFileSync(join(env.OPENSANDBOX_STATE,'pg-user'),'utf8').trim()}
  })
  await reject(()=>complete(owner,stale.id,[staleTag]),409,404)
  const file = archive(), size = statSync(file).size
  assert.ok(size>256*1024*1024)
  const {id,partSize,urls} = await start('large-archive',size)
  assert.equal(urls.length,Math.ceil(size/partSize))
  assert.ok(urls.length>1)
  const hash = createHash('sha256'), etags = [], fd = openSync(file,'r')
  try {
    for(const [i,url] of urls.entries()){
      const part = Buffer.alloc(Math.min(partSize,size-i*partSize))
      assert.equal(readSync(fd,part),part.length)
      hash.update(part)
      etags.push(await send(url,part))
    }
  } finally { closeSync(fd) }
  const job = await complete(owner,id,etags)
  assert.equal(job.id,id)
  assert.equal(job.status,'queued')
  await reject(()=>complete(owner,id,etags),409)
  const result = await until(async()=>{
    const row = await owner.ui(path+'/'+id)
    return ['failed','ready'].includes(row.status) && row
  },'分片镜像导入',960)
  assert.equal(result.status,'ready',JSON.stringify([result.stage,result.logs,result.error]))
  assert.equal(result.sourceDigest,'sha256:'+hash.digest('hex'))
  assert.ok(result.templateID)
  await owner.ui('templates/'+result.templateID,undefined,'DELETE')
  await until(()=>owner.ui(path+'/'+stale.id).then(()=>false,e=>e.status===404),'过期上传清理',90)
  assert.equal((await fetch(stale.urls[0],{method:'PUT',body:Buffer.alloc(10)})).status,404)
  console.log('PASS 过期会话拒绝、Worker 清理、旧地址失效')
  console.log('PASS MinIO 分片上传、摘要一致、重复完成拒绝、试跑发布',size,'bytes',urls.length,'parts')
} finally {
  rmSync(tmp,{recursive:true,force:true})
  await reset(team)
  await reset(global)
  await Promise.all([owner.logout(),other.logout(),admin.logout(),viewer.logout()])
}
