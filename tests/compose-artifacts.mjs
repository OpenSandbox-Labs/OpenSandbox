// 仅对独立 Compose 项目运行，凭据从该项目临时读取，不能复用开发环境的登录状态。
import { execFileSync } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import assert from 'node:assert/strict'
import { Sandbox } from '@e2b/code-interpreter'

const env = process.env
assert.equal(process.getuid(),0,'导入测试应用需在本机发布节点运行')
assert.match(env.COMPOSE_PROJECT_NAME || '', /^osci[a-z0-9_-]+$/)
const run = (cmd, ...args) => execFileSync(cmd, args, { encoding:'utf8', timeout:90000 }).trim()
const api = (...args) => run('docker','compose','exec','-T','api',...args)
const setting = key => api('printenv','OPENSANDBOX_'+key)
const port = setting('PORT')
assert.match(port,/^\d+$/)
assert.notEqual(port,'18789')
const endpoint = setting('ARTIFACT_ENDPOINT')
assert.match(endpoint,/^http:\/\/127\.0\.0\.1:\d+$/)
const bucket = setting('ARTIFACT_BUCKET')
assert.equal(bucket,'opensandbox')
const workerState = resolve(env.OPENSANDBOX_WORKER_STATE || '.state/compose-worker')
const node = env.OPENSANDBOX_NODE || 'node-local'
assert.match(node,/^[a-z0-9][a-z0-9-]*$/)
const worker = join(workerState,'runs','opensandbox','worker',node)
assert.ok(readFileSync(join(workerState,'worker.key'),'utf8').trim() === api('cat','/state/worker.key'),'Worker 与项目不匹配')
const state = mkdtempSync('/tmp/os-artifacts-')
process.on('exit',()=>rmSync(state,{recursive:true,force:true}))
const ns = 'opensandbox'
Object.assign(env,{OPENSANDBOX_STATE:state, OPENSANDBOX_NAMESPACE:ns, OPENSANDBOX_URL:'http://127.0.0.1:'+port})
mkdirSync(join(state,'runs',ns),{recursive:true})
for (const file of ['demo.key','admin.key','artifact-access','artifact-secret','runs/'+ns+'/api-'+port+'.instance']) {
  writeFileSync(join(state,file),api('cat','/state/'+file),{mode:0o600})
}
const { client, until } = await import('./runtime.mjs')
const user = await client()
const opts = {...user.opts, requestTimeoutMs:120000, timeoutMs:600000}
const marker = 'proof-'+randomBytes(10).toString('hex')
// 独立用 S3 签名请求检查对象，防止只验证到本机缓存。密钥不进入进程参数。
function uploaded(key) {
  const secret = name => readFileSync(join(state,'artifact-'+name),'utf8')
  const status = execFileSync('curl',['-q','--noproxy','*','-sS','--head','--max-time','15','--aws-sigv4','aws:amz:us-east-1:s3',
    '--config','-','-o','/dev/null','-w','%{http_code}',endpoint+'/'+bucket+'/'+key],
    {input:'user = "'+secret('access')+':'+secret('secret')+'"\n',encoding:'utf8'})
  assert.equal(status,'200',key)
}
function evict(path) {
  assert.ok(existsSync(path),path)
  rmSync(path,{recursive:true})
  assert.ok(!existsSync(path))
}
async function checkpoint() {
  const box = await Sandbox.create(opts)
  const sid = box.sandboxId
  assert.match(sid,/^[a-zA-Z0-9_-]+$/)
  const file = '/home/user/proof.txt'
  const js = async (b,code) => (await b.runCode(code,{language:'javascript'})).text
  let snap
  try {
    await box.files.write(file,marker)
    assert.equal(await js(box,'let retained=41; retained'),'41')
    assert.equal(await box.pause(),true)
    const paused = join(worker,sid,'snapshot')
    const {generation} = JSON.parse(readFileSync(join(paused,'manifest'),'utf8'))
    snap = await user.api('/sandboxes/'+sid+'/snapshots',{memory:true})
    assert.match(snap.id,/^[a-zA-Z0-9_-]+$/)
    for (const prefix of ['checkpoints/'+sid+'/'+generation,'snapshots/'+snap.id]) {
      for (const part of ['manifest','memory.enc','work.enc']) uploaded(prefix+'/'+part)
    }
    evict(paused)
    evict(join(worker,'snapshots',snap.id))
    const verify = async b => {
      assert.equal(await b.files.read(file),marker)
      assert.equal(await js(b,'++retained'),'42')
    }
    await verify(await Sandbox.connect(sid,opts))
    console.log('PASS S3 检查点清缓存后原会话恢复文件和 JS 内存')
    const clone = await Sandbox.create(snap.id,opts)
    try { await verify(clone) } finally { await clone.kill() }
    console.log('PASS S3 命名快照清缓存后独立恢复文件和 JS 内存')
  } finally {
    await user.remove(sid)
    if (snap) await user.api('/snapshots/'+snap.id,undefined,'DELETE')
  }
}

async function template() {
  const hash = data => createHash('sha256').update(data).digest('hex')
  const team = (await user.ui('me')).team
  const scope = hash(team)
  const cache = env.OPENSANDBOX_DISTRIBUTION_DIR || (env.OPENSANDBOX_PREBUILT==='1'
    ? '/var/lib/opensandbox/distribution' : join(workerState,'distribution'))
  const base = readFileSync('.cache/image','utf8').trim()
  assert.match(base,/^[a-f0-9]{64}$/)
  const guest = join(cache,'scoped/public/roots',base,'bin/opensandbox-guest')
  assert.ok(existsSync(guest))
  const dir = join(cache,'scoped',scope)
  const indexes = join(dir,'manifests')
  const existing = new Set(existsSync(indexes)?readdirSync(indexes):[])
  // 发布命令只连接已核对身份的 Compose 项目，不继承外部数据库地址或凭据目录。
  for (const file of ['database-url','redis-url']) assert.ok(!existsSync(join(workerState,file)))
  const publisher = {
    PATH:env.PATH, RUST_LOG:'off', OPENSANDBOX_STATE:workerState, OPENSANDBOX_NAMESPACE:ns,
    OPENSANDBOX_PG_PORT:setting('PG_PORT'), OPENSANDBOX_REDIS_PORT:setting('REDIS_PORT'),
    OPENSANDBOX_ARTIFACT_ENDPOINT:endpoint, OPENSANDBOX_ARTIFACT_BUCKET:bucket,
    OPENSANDBOX_DISTRIBUTION_DIR:cache, OPENSANDBOX_DISTRIBUTION_MODE:'local',
    OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:env.OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY,
    OPENSANDBOX_DISTRIBUTION_SIGNING_KEY:env.OPENSANDBOX_DISTRIBUTION_SIGNING_KEY
  }
  const cli = (...args) => execFileSync('target/debug/opensandbox',args,
    {env:publisher,encoding:'utf8',timeout:120000}).trim().split('\n').at(-1)
  const source = join(state,'source'), layout = join(state,'layout')
  mkdirSync(join(source,'app'),{recursive:true})
  // 随机文件超过 ComposeFS 内联上限，清理后必须从 S3 取回本轮特有的数据包。
  const payload = randomBytes(256*1024)
  const expected = hash(payload)
  writeFileSync(join(source,'app/proof'),payload)
  const digest = cli('oci-pack',source,layout)
  assert.match(digest,/^sha256:[a-f0-9]{64}$/)
  const admin = await client('admin')
  let approved = false, first
  try {
    await admin.ui('artifacts',{name:marker,team,digest})
    approved = true
    const published = JSON.parse(cli('oci-import',team,digest,layout))
    assert.equal(published.artifact.digest,digest)
    assert.equal(published.scope,scope)
    const image = hash(JSON.stringify(['oci-app-v1',scope,published.artifact]))
    assert.equal(published.image,image)
    assert.notEqual(image,base)
    assert.ok(!existing.has(image+'.json'),'不能清理其他模板的签名视图')
    evict(source)
    evict(layout)
    first = await user.ui('templates',{name:marker,cpuCount:0.5,artifactDigest:digest})
    assert.equal(first.status,'ready',first.lastError)
    assert.equal(first.imageDigest,base)
    // 修改启动命令只变更构建号，基础根和已授权应用都应沿用原摘要。
    const t = await user.ui('templates/'+first.id,{
      startCommand:"sha256sum /app/proof | cut -d' ' -f1 > version",
      readyCommand:'test "$(cat version)" = '+expected
    },'PATCH')
    assert.equal(t.status,'ready',t.lastError)
    assert.notEqual(t.build,first.build)
    assert.equal(t.imageDigest,first.imageDigest)
    assert.equal(t.artifactDigest,digest)
    const index = join(indexes,image+'.json')
    const root = join(dir,'roots',image)
    const proof = join(root,'app/proof')
    assert.equal(hash(readFileSync(proof)),expected)
    const signed = JSON.parse(readFileSync(index,'utf8'))
    const {manifest,signature} = signed
    assert.equal(manifest.scope,scope)
    assert.equal(manifest.image,image)
    assert.match(signature,/^[a-f0-9]{128}$/)
    assert.ok(manifest.packs.length>0)
    const prefix = 'distribution/v2/'+scope+'/'
    uploaded(prefix+'manifests/'+image+'.json')
    uploaded(prefix+'metadata/'+manifest.metadata+'.cfs')
    for (const {id,verity} of manifest.packs) {
      uploaded(prefix+'packs/'+id+'.erofs')
      uploaded(prefix+'verity/'+verity+'.verity')
    }
    // 只驱逐本轮私有应用，公共底图和其他模板共用的内容包由 Worker 保留。
    const {id} = await admin.ui('distribution/nodes/'+node,{action:'clean',scope,image})
    await until(async()=>{
      const command = (await admin.ui('distribution')).commands.find(c=>c.id===id)
      assert.notEqual(command?.status,'failed','清理签名视图失败')
      return command?.status==='succeeded'
    },'清理签名视图',60)
    assert.ok(!existsSync(index) && !existsSync(proof) && existsSync(guest))
    assert.ok(manifest.packs.some(p=>!existsSync(join(dir,'packs',p.id+'.erofs'))))
    const box = await Sandbox.create(t.id,opts)
    try {
      assert.equal((await box.commands.run('cat version')).stdout.trim(),expected)
      assert.deepEqual(JSON.parse(readFileSync(index,'utf8')),signed)
      assert.equal(run('findmnt','-n','-o','FSTYPE','--mountpoint',root),'overlay')
      assert.equal(hash(readFileSync(proof)),expected)
      assert.ok(!existsSync(layout) && !existsSync(join('.cache/images',image)))
      console.log('PASS S3 自定义模板清缓存后拉取并执行启动命令')
    } finally { await box.kill() }
  } finally {
    if (first) await user.ui('templates/'+first.id,undefined,'DELETE')
    if (approved) await admin.ui('artifacts',{team,digest},'DELETE')
    await admin.logout()
  }
}
await checkpoint()
await template()
