// 真正生成 docker-save 归档，交由独立 Worker 扫描、注入和试跑。外部 Registry 必须显式指定。
import { execFileSync } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, request, root, until } from './runtime.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const owner = await client(), other = await client('other')
const name = 'import-' + randomBytes(5).toString('hex')
const tmp = mkdtempSync(join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'registry-'))
const path = 'template-imports'
const credentials = path + '/credentials'
const password = randomBytes(24).toString('hex')
const reject = (fn, ...codes) => assert.rejects(fn,e=>codes.includes(e.status))
const templates = new Set(), sessions = new Set(), snapshots = new Set()
let credential, warm

function archive() {
  const tree = join(tmp,'tree'), layout = join(tmp,'layout'), tar = join(tmp,'image.tar')
  const ref = layout + ':runtime'
  for(const sub of ['bin','home/user','dev/pts','proc','tmp','mnt/live','app','etc','usr/bin'])
    mkdirSync(join(tree,sub),{recursive:true})
  writeFileSync(join(tree,'app/proof.bin'),Buffer.alloc(1024*1024,41))
  copyFileSync('/usr/bin/busybox', join(tree,'bin/busybox'))
  for(const app of ['sh','cat','id','grep']) symlinkSync('busybox',join(tree,'bin',app))
  // 验收脚本以 0077 启动，显式让 UID 1000 可以进入受信测试镜像的目录。
  execFileSync('chmod',['-R','a+rX',tree])
  const umoci = (...args) => execFileSync('umoci',args)
  umoci('init','--layout',layout)
  umoci('new','--image',ref)
  execFileSync('tar',['-C',tree,'-cf',join(tmp,'layer.tar'),'.'])
  umoci('raw','add-layer','--image',ref,join(tmp,'layer.tar'))
  umoci('config','--image',ref,'--config.env','PROBE='+name,'--config.workingdir','/app',
    '--config.entrypoint','/bin/sh','--config.cmd=-c','--config.cmd=printf "%s:%s" "$PROBE" "$PWD" > /home/user/entry')
  execFileSync('skopeo',['copy','--quiet','oci:'+ref,'docker-archive:'+tar+':localhost/probe:latest'])
  return readFileSync(tar)
}
async function upload(body,options={}) {
  const query = new URLSearchParams({name,...options})
  const response = await fetch(root+'/console/'+path+'/upload?'+query,{
    method:'POST', headers:{...owner.login,'content-type':'application/octet-stream'},
    body, redirect:'error', signal:AbortSignal.timeout(60000)
  })
  assert.ok(response.ok,'upload HTTP '+response.status)
  return response.json()
}
async function finish(job, status='ready') {
  assert.ok(job.id)
  assert.equal(job.status,'queued')
  const result = await until(async()=>{
    const row = await owner.api('/'+path+'/'+job.id)
    assert.ok(!JSON.stringify(row).includes(password))
    if (row.templateID) templates.add(row.templateID)
    if (row.snapshotID) snapshots.add(row.snapshotID)
    return ['failed','ready'].includes(row.status) && row
  },'镜像导入 '+job.id,960)
  assert.equal(result.status,status,JSON.stringify([result.stage,result.logs,result.error]))
  assert.ok(result.logs.length>=2)
  if(status==='ready'){
    assert.match(result.sourceDigest,/^sha256:[a-f0-9]{64}$/)
    assert.match(result.imageDigest,/^[a-f0-9]{64}$/)
    assert.ok(result.templateID)
  }else assert.ok(result.error)
  return result
}
async function create(templateID) {
  const box = await owner.api('/sandboxes',{templateID,timeout:180})
  sessions.add(box.sandboxID)
  return box
}
async function shell(box,code) {
  const result = await owner.ui('sandboxes/'+box.sandboxID+'/tool',{type:'shell',code})
  assert.equal(result.exitCode,0)
  return Buffer.from(result.stdout,'base64').toString().trim()
}
async function remove(box) {
  await owner.remove(box.sandboxID)
  sessions.delete(box.sandboxID)
}
try {
  await reject(()=>request('/'+path),401,403)
  const config = await owner.ui(path)
  assert.ok(config.enabled,'启用 OPENSANDBOX_IMAGE_IMPORT=1 后运行')
  const registry = config.registries[0]
  assert.ok(registry)
  await reject(()=>owner.ui(path,{name,image:'unlisted.invalid/fixture:latest'}),400)
  await reject(()=>owner.ui(path,{name,image:registry+'/fixture:latest',prewarm:11}),400)
  credential = await owner.ui(credentials,{name,registry,username:'probe',password})
  assert.ok(credential.id)
  const list = await owner.ui(path)
  assert.ok(list.credentials.some(c=>c.id===credential.id))
  assert.ok(!JSON.stringify([credential,list]).includes(password))
  assert.ok(!(await other.ui(path)).credentials.some(c=>c.id===credential.id))
  await reject(()=>other.ui(credentials+'/'+credential.id,undefined,'DELETE'),403,404)
  await reject(()=>other.ui(path,{name,image:registry+'/fixture:latest',credentialID:credential.id}),403,404)
  await owner.ui(credentials+'/'+credential.id,undefined,'DELETE')
  credential = null
  console.log('PASS 凭证脱敏、跨租户拒绝、仓库白名单、输入边界和匿名拒绝')

  const bad = await finish(await upload(Buffer.from('invalid archive'),{name:name+'-bad'}),'failed')
  assert.ok(!bad.templateID)
  await finish(await owner.ui(path+'/'+bad.id+'/retry',{}),'failed')
  console.log('PASS 损坏归档导入失败，可追踪并重新执行，未发布模板')

  const bytes = archive()
  const job = await finish(await upload(bytes,{snapshot:true,prewarm:1,memoryMB:256,cpuCount:0.5,
    initCommand:'echo initialized > init',readyCommand:'test -s entry && test -s init'}))
  assert.equal(job.sourceDigest,'sha256:'+createHash('sha256').update(bytes).digest('hex'))
  assert.ok(job.snapshotID)
  for(const stage of ['scan','inject','trial','published']) assert.ok(job.logs.includes(stage))
  await reject(()=>other.api('/'+path+'/'+job.id),403,404)
  await reject(()=>other.ui('templates',{name,imageDigest:job.imageDigest}),400,403,404)
  await reject(()=>owner.ui(path+'/'+job.id+'/retry',{}),409)
  await reject(()=>owner.ui(path+'/'+job.id+'/check',{}),409)
  assert.ok(!(await other.ui(path)).jobs.some(j=>j.id===job.id))
  warm='templates/'+job.templateID+'/prewarm'
  await until(async()=> (await owner.ui(warm)).idle>=1,'预热实例就绪',120)
  const box = await create(job.templateID)
  assert.equal(box.startup.layer,'warm')
  const proof = 'test "$(id -u)" = 1000 && test "$(cat init)" = initialized && cat entry'
  assert.equal(await shell(box,proof),name+':/app')
  const sdk = await Sandbox.connect(box.sandboxID,owner.opts)
  const result = await sdk.runCode("from opensandbox_memory import open_asset\nasset=open_asset('/app/proof.bin')\nsum(asset[::4096])",{language:'python'})
  assert.equal(result.error,undefined,JSON.stringify(result.error))
  assert.equal(result.text,String(256*41))
  const sample = await owner.ui(path+'/'+job.id+'/memory')
  assert.ok(sample.instances>=1 && sample.sampled>=1 && sample.rssBytes>0,JSON.stringify(sample))
  assert.equal(sample.sharedBytes,sample.rssBytes-sample.pssBytes)
  await reject(()=>other.ui(path+'/'+job.id+'/memory'),403,404)
  console.log('PASS 用户镜像内置 Python 映射真实应用数据、共享页统计及隔离')
  await remove(box)
  await owner.ui(warm,undefined,'DELETE')
  warm=null
  const restored = await create(job.snapshotID)
  assert.equal(await shell(restored,proof),name+':/app')
  await remove(restored)
  const edited=await owner.ui('templates/'+job.templateID,{description:'只更新说明'},'PATCH')
  assert.equal(edited.status,'ready',edited.lastError)
  assert.notEqual(edited.build,job.revision)
  assert.equal(edited.imageDigest,job.imageDigest)
  const kept=await create(job.templateID)
  assert.equal(await shell(kept,proof),name+':/app')
  await remove(kept)
  console.log('PASS Docker save 摘要、环境变量、入口、工作目录、非特权身份、就绪检查、预热命中、快照恢复')
  if(env.REGISTRY_FIXTURE){
    const dir=env.REGISTRY_FIXTURE, registry='127.0.0.1:46798', image=registry+'/trial/probe:latest'
    const ref=join(tmp,'layout')+':runtime'
    const push=()=>execFileSync('skopeo',['copy','--authfile',join(dir,'auth.json'),'oci:'+ref,'docker://'+image])
    push()
    const tracked={name:name+'-private',image,autoUpdate:true,readyCommand:'test -s entry'}
    await finish(await owner.ui(path,tracked),'failed')
    credential=await owner.ui(credentials,{name,registry,username:'probe',password:readFileSync(join(dir,'token'),'utf8').trim()})
    const first=await finish(await owner.ui(path,{...tracked,credentialID:credential.id}))
    const update=async (command,status)=>{
      execFileSync('umoci',['config','--image',ref,'--config.cmd=-c','--config.cmd='+command])
      push()
      return finish(await owner.ui(path+'/'+first.id+'/check',{}),status)
    }
    const newer=await update('echo second > /home/user/entry','ready')
    assert.equal(newer.templateID,first.templateID)
    assert.notEqual(newer.revision,first.revision)
    assert.notEqual(newer.sourceDigest,first.sourceDigest)
    const failed=await update('exit 1','failed')
    assert.equal(failed.stage,'trial')
    const verify=await create(first.templateID)
    assert.equal(await shell(verify,'cat entry'),'second')
    await remove(verify)
    console.log('PASS 私有 TLS 仓库、匿名拒绝、凭证拉取、标签变更发布及试跑失败保留上一版本')
  }
  if(env.REGISTRY_TEST_IMAGE){
    const image=env.REGISTRY_TEST_IMAGE
    const remote=await finish(await owner.api('/'+path,{name:name+'-remote',image,autoUpdate:!image.includes('@')}))
    const test=await create(remote.templateID)
    assert.equal(await shell(test,'echo ready'),'ready')
    await remove(test)
    const checked=await finish(await owner.api('/'+path+'/'+remote.id+'/check',{}))
    assert.equal(checked.templateID,remote.templateID)
    assert.equal(checked.sourceDigest,remote.sourceDigest)
    assert.equal(checked.revision,remote.revision)
    assert.ok(checked.logs.includes('unchanged'))
    const stop=await owner.api('/'+path+'/'+remote.id+'/stop',{})
    assert.equal(stop.autoUpdate,false)
    console.log('PASS 真实远端镜像拉取、摘要固定、运行、未变化检查及关闭更新')
  }else console.log('未执行外部 Registry 拉取，需设置 REGISTRY_TEST_IMAGE')
} finally {
  rmSync(tmp,{recursive:true,force:true})
  if(credential)await owner.ui(credentials+'/'+credential.id,undefined,'DELETE')
  if(warm)await owner.ui(warm,undefined,'DELETE')
  for(const sid of sessions)await owner.remove(sid)
  for(const snap of snapshots)await owner.api('/snapshots/'+snap,undefined,'DELETE',{},[404])
  for(const uid of templates)await owner.ui('templates/'+uid,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
