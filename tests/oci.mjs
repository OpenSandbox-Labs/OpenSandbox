// 仅在独立验收空间创建本地 OCI 测试目录。应用代码只由真实 gVisor Guest 运行。
import { execFileSync,spawnSync } from 'node:child_process'
import { createHash,randomBytes } from 'node:crypto'
import { mkdirSync,mkdtempSync,readFileSync,rmSync,statSync,symlinkSync,utimesSync,writeFileSync } from 'node:fs'
import { join,resolve } from 'node:path'
import { gzipSync } from 'node:zlib'
import { assert,client,save } from './runtime.mjs'

const namespace=process.env.OPENSANDBOX_NAMESPACE||''
assert.match(namespace,/^opensandbox_test_[a-f0-9]{12}$/)
const home=resolve(process.env.OPENSANDBOX_STATE,'runs',namespace)
const tmp=mkdtempSync(join(home,'oci-fixture-'))
const a=await client(),other=await client('other'),admin=await client('admin'),viewer=await client('viewer')
const team=(await a.ui('me')).team
const title='trusted-'+randomBytes(5).toString('hex')
const reject=(fn,status)=>assert.rejects(fn,e=>e.status===status)
const sha=bytes=>'sha256:'+createHash('sha256').update(bytes).digest('hex')
const json=x=>JSON.stringify(x)
const mime='application/vnd.oci.image.'
function tar(role,name,content,test=''){
  const base=mkdtempSync(join(tmp,'src-'))
  const file=join(base,role,name)
  mkdirSync(join(base,role))
  if(test==='link') symlinkSync('../deps/calc.cjs',file)
  else writeFileSync(file,content)
  const flags=test==='traversal'?['--transform=s|app/main.cjs|app/../main.cjs|']:[]
  return execFileSync('tar',['--format=ustar','--mtime=@0','--owner=0','--group=0',...flags,'-cf','-','-C',base,role])
}
const dep=tar('deps','calc.cjs','module.exports = x => x * 2 + 2')
function layout(version,test=''){
  const path=mkdtempSync(join(tmp,'layout-'))
  const blobs=join(path,'blobs','sha256')
  mkdirSync(blobs,{recursive:true})
  const blob=(media,data)=>{
    const bytes=Buffer.isBuffer(data)?data:Buffer.from(json(data))
    const digest=sha(bytes)
    writeFileSync(join(blobs,digest.slice(7)),bytes)
    return {mediaType:mime+media,digest,size:bytes.length}
  }
  const app=tar('app','main.cjs',"console.log('"+version+"',require('/deps/calc.cjs')(20))",test)
  const appBlob=blob('layer.v1.tar',app)
  const config=blob('config.v1+json',{
    architecture:process.arch==='x64'?'amd64':process.arch,os:'linux',
    config:test==='command'?{Cmd:['ignored']}: {},
    rootfs:{type:'layers',diff_ids:[sha(dep),sha(test==='diff'?dep:app)]}
  })
  const manifest=blob('manifest.v1+json',{schemaVersion:2,config,layers:[blob('layer.v1.tar+gzip',gzipSync(dep)),appBlob]})
  writeFileSync(join(path,'oci-layout'),json({imageLayoutVersion:'1.0.0'}))
  writeFileSync(join(path,'index.json'),json({schemaVersion:2,manifests:[manifest]}))
  return {path,digest:manifest.digest,app:join(blobs,appBlob.digest.slice(7))}
}
const approve=({digest})=>admin.ui('artifacts',{name:title,team,digest})
const revoke=({digest})=>admin.ui('artifacts',{team,digest},'DELETE')
const runImport=({path,digest})=>spawnSync('./target/debug/opensandbox',['oci-import',team,digest,path],{encoding:'utf8',timeout:15000})
function publish(f){
  const p=runImport(f)
  assert.equal(p.status,0,p.stderr)
  return JSON.parse(p.stdout.trim().split('\n').at(-1))
}
function denyImport(f,reason){
  const p=runImport(f)
  assert.equal(p.status,1)
  assert.match(p.stderr,reason)
}
const cache=layer=>join(home,'oci',layer.diffId.slice(7))
const create=(id,digest,version)=>a.api('/sandboxes',{templateID:id,templateVersion:version,expectedArtifactDigest:digest,timeout:180})
async function shell(instance,code){
  const r=await a.ui('sandboxes/'+instance.sandboxID+'/tool',{type:'shell',code})
  assert.equal(r.exitCode,0,'沙箱命令退出异常')
  return Buffer.from(r.stdout,'base64').toString().trim()
}
const verify=async(instance,f,v)=>{
  assert.equal(instance.artifactDigest,f.digest)
  assert.equal(await shell(instance,'cat result; node /app/main.cjs'),v+' 42\n'+v+' 42')
  await shell(instance,'test "$(id -u)" = 1000 && test -x /bin/opensandbox-guest && test ! -e /var/run/docker.sock && ! touch /app/override && ! touch /deps/override && ! (echo x > /deps/calc.cjs)')
}
const drop=instance=>a.remove(instance.sandboxID)
try {
  const source=mkdtempSync(join(tmp,'pack-'))
  mkdirSync(join(source,'app'))
  const script=join(source,'app','packed.cjs')
  writeFileSync(script,"console.log('packed')")
  const pack=path=>({path,digest:execFileSync('./target/debug/opensandbox',['oci-pack',source,path],{encoding:'utf8'}).trim()})
  const packed=pack(join(tmp,'layout-one'))
  utimesSync(script,10000,20000)
  assert.equal(pack(join(tmp,'layout-two')).digest,packed.digest)
  symlinkSync('packed.cjs',join(source,'app','linked'))
  assert.equal(spawnSync('./target/debug/opensandbox',['oci-pack',source,join(tmp,'linked')]).status,1)
  await approve(packed)
  assert.equal(publish(packed).artifact.layers.length,1)
  const simple=await a.ui('templates',{name:title+'-pack',cpuCount:0.5,artifactDigest:packed.digest})
  assert.equal(simple.status,'ready',simple.lastError)
  const single=await create(simple.id,packed.digest)
  assert.equal(await shell(single,'node /app/packed.cjs'),'packed')
  await drop(single)
  await a.ui('templates/'+simple.id,undefined,'DELETE')
  await revoke(packed)
  console.log('PASS 本地确定性打包、拒绝链接、单层产物导入和沙箱内执行')
  const first=layout('one'),second=layout('two')
  const approval={team,digest:first.digest,name:title}
  await reject(()=>viewer.ui('artifacts',approval),403)
  await reject(()=>a.ui('artifacts',approval),404)
  await reject(()=>approve({digest:'sha256:../../file'}),400)
  denyImport(first,/未获批准/)
  await approve(first)
  assert.deepEqual(await a.ui('artifacts'),[])
  const bytes=readFileSync(first.app)
  const damaged=Buffer.from(bytes)
  damaged[100]^=1
  writeFileSync(first.app,damaged)
  denyImport(first,/摘要或大小/)
  writeFileSync(first.app,bytes)
  for(const [test,reason] of [['link',/普通文件/],['traversal',/层路径/],['diff',/diff_ids/],['command',/启动参数/]]){
    const f=layout('bad-'+test,test)
    await approve(f)
    denyImport(f,reason)
    await revoke(f)
  }
  assert.deepEqual(await a.ui('artifacts'),[])
  console.log('PASS 管理员预授权、未发布不可用、摘要与 diff_ids 校验、越界路径和链接拒绝、镜像命令拒绝')
  const one=publish(first)
  assert.deepEqual(one.reusedLayers,[])
  assert.deepEqual(publish(first).reusedLayers,['deps','app'])
  if(process.env.OPENSANDBOX_OCI_WEB==='1'){
    const { verifyCatalog }=await import('./oci-web.mjs')
    await verifyCatalog(a,title,one.artifact)
  }
  const inode=statSync(join(cache(one.artifact.layers[0]),'calc.cjs')).ino
  await approve(second)
  const two=publish(second)
  assert.deepEqual(two.reusedLayers,['deps'])
  assert.equal(inode,statSync(join(cache(two.artifact.layers[0]),'calc.cjs')).ino)
  assert.equal((await a.ui('artifacts')).length,2)
  assert.deepEqual(await other.ui('artifacts'),[])
  await reject(()=>other.ui('templates',{name:title,artifactDigest:first.digest}),409)
  await reject(()=>a.api('/sandboxes',{templateID:'base',artifactDigest:first.digest}),400)
  await reject(()=>create('base',first.digest),409)
  const old=await a.ui('templates',{name:title,cpuCount:0.5,artifactDigest:first.digest,
    initCommand:'node /app/main.cjs > result',readyCommand:'test -s result'})
  assert.equal(old.status,'ready',old.lastError)
  assert.deepEqual(old.artifact,one.artifact)
  const path='templates/'+old.id
  await reject(()=>a.ui(path+'/prewarm',{minIdle:1,maxIdle:1}),400)
  const before=await create(old.id,first.digest)
  await verify(before,first,'one')
  const latest=await a.ui(path,{artifactDigest:second.digest,imageDigest:old.imageDigest},'PATCH')
  assert.notEqual(latest.build,old.build,latest.lastError)
  await verify(before,first,'one')
  await drop(before)
  await reject(()=>create(old.id,first.digest),409)
  const updated=await create(old.id,second.digest)
  await verify(updated,second,'two')
  await drop(updated)
  console.log('PASS 工作区隔离、真实复用压缩依赖层、只读权限、固定摘要创建和跨版本隔离')
  const failed=await a.ui(path,{artifactDigest:first.digest,initCommand:'exit 7'},'PATCH')
  assert.equal(failed.build,latest.build)
  assert.equal(failed.artifactDigest,second.digest)
  assert.equal(failed.history[0].status,'failed')
  const rollback=await a.ui(path+'/rollback',{build:old.build,expectedBuild:latest.build})
  assert.equal(rollback.artifactDigest,first.digest)
  const current=await create(old.id,first.digest)
  await verify(current,first,'one')
  const snapshot=await a.api('/sandboxes/'+current.sandboxID+'/snapshots',{mode:'full',name:title+'-snap'})
  await drop(current)
  const copy=await create(snapshot.snapshotID,first.digest)
  await verify(copy,first,'one')
  await revoke(first)
  await verify(copy,first,'one')
  await reject(()=>create(snapshot.snapshotID,first.digest),409)
  await reject(()=>create(old.id,first.digest),409)
  await drop(copy)
  await a.api('/snapshots/'+snapshot.snapshotID,undefined,'DELETE')
  await a.ui(path+'/rollback',{build:latest.build})
  await reject(()=>a.ui(path+'/rollback',{build:old.build}),409)
  console.log('PASS 构建失败保留上一版、历史回滚、快照复用、撤回授权阻止快照克隆和后续创建')
  // 仅破坏验收命名空间中暂停使用的测试副本，验证启动时复核完整性和失败释放配额。
  const file=join(cache(two.artifact.layers[1]),'main.cjs')
  const original=readFileSync(file),beforeQuota=(await a.quota()).active
  try {
    writeFileSync(file,'damaged')
    denyImport(second,/缓存已损坏/)
    await reject(()=>create(old.id,second.digest),503)
    assert.equal((await a.quota()).active,beforeQuota)
  } finally { writeFileSync(file,original) }
  const repaired=await create(old.id,second.digest)
  await verify(repaired,second,'two')
  await drop(repaired)
  await a.ui(path,undefined,'DELETE')
  await revoke(second)
  assert.deepEqual(await a.ui('artifacts'),[])
  save('oci',{manifest:first.digest,updated:second.digest,reused:two.reusedLayers,dependency:two.artifact.layers[0].digest})
  console.log('PASS 只读缓存损坏时拒绝启动和复用、释放实例额度、修复后按摘要重新验收')
} finally {
  rmSync(tmp,{recursive:true,force:true})
  await Promise.all([a,other,admin,viewer].map(t=>t.logout()))
}
