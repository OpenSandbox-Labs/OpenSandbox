// 仅对独立 Compose 项目运行，凭据从该项目临时读取，不能复用开发环境的登录状态。
import { execFileSync } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import assert from 'node:assert/strict'
import { Sandbox } from '@e2b/code-interpreter'

const env = process.env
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
for (const file of ['demo.key','artifact-access','artifact-secret','runs/'+ns+'/api-'+port+'.instance']) {
  writeFileSync(join(state,file),api('cat','/state/'+file),{mode:0o600})
}
const { client } = await import('./runtime.mjs')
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
  const dirs = ['.cache/images','.cache/oci']
  const existing = new Set(dirs.flatMap(dir=>existsSync(dir)?readdirSync(dir):[]))
  const t = await user.ui('templates',{name:marker,cpuCount:0.5,
    startCommand:'printf '+marker+' > version',readyCommand:'test "$(cat version)" = '+marker})
  try {
    assert.equal(t.status,'ready',t.lastError)
    const digest = t.imageDigest
    assert.match(digest,/^[a-f0-9]{64}$/)
    // 只驱逐本次新建的镜像，禁止触碰基础镜像和其他模板。
    assert.notEqual(digest,readFileSync('.cache/image','utf8').trim())
    assert.ok(!existing.has(digest),'模板未生成新镜像')
    const index = join('.cache/oci',digest,'index.json')
    const manifest = JSON.parse(readFileSync(index,'utf8')).manifests
    assert.ok(manifest.some(m=>m.digest==='sha256:'+digest))
    const dir = join('.cache/oci',digest,'blobs/sha256')
    const image = JSON.parse(readFileSync(join(dir,digest),'utf8'))
    for (const hash of [digest, ...[image.config,...image.layers].map(d=>d.digest.slice(7))]) {
      uploaded('oci/images/'+digest+'/blobs/sha256/'+hash)
    }
    for (const dir of dirs) evict(join(dir,digest))
    const box = await Sandbox.create(t.id,opts)
    try {
      assert.equal((await box.commands.run('cat version')).stdout.trim(),marker)
      assert.ok(existsSync(join('.cache/images',digest,'bin/opensandbox-guest')))
      console.log('PASS S3 自定义模板清缓存后拉取并执行启动命令')
    } finally { await box.kill() }
  } finally { await user.ui('templates/'+t.id,undefined,'DELETE') }
}
await checkpoint()
await template()
