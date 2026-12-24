// 在隔离的双机环境执行。只回收本轮沙箱，保留已接入的 Worker 供复测。
import { Sandbox } from '@e2b/code-interpreter'
import { readFileSync, statSync } from 'node:fs'
import { assert, client, request, sleep, until } from './runtime.mjs'

const { OPENSANDBOX_SSH_FILE:file, OPENSANDBOX_SSH_NODE:existing } = process.env
assert.match(process.env.OPENSANDBOX_NAMESPACE || "", /^opensandbox_test_[a-f0-9]{12}$/)
const pool = 'pool-local', path = 'workers/ssh'
const admin = await client('admin'), tenant = await client(), viewer = await client('viewer')
const opts = {...tenant.opts, timeoutMs:300000, requestTimeoutMs:90000}
const boxes = []
const nodes = async () => (await admin.ui('pools')).find(p=>p.id===pool).nodes
const session = box => admin.ui('sandboxes/'+box.sandboxId)
const denied = promise => assert.rejects(promise,e=>[401,403].includes(e.status))
async function mode(id,mode) {
  const {revision} = (await nodes()).find(n=>n.id===id)
  await admin.ui('nodes/'+id,{revision,mode,reason:'SSH 双机停调验收'},'PATCH')
}
async function create(label) {
  const box = await Sandbox.create('base',opts)
  boxes.push(box.sandboxId)
  await box.commands.run('printf '+label+' > proof')
  return box
}
async function verify(box,label) {
  assert.equal((await box.commands.run('cat proof')).stdout,label)
}

let stopped
try {
  // 权限验证用空载荷，避免把真实密码交给非管理员会话。
  await denied(request('/admin/api/'+path,{},{}))
  await denied(request('/admin/api/'+path,tenant.login,{}))
  await denied(viewer.ui(path,{}))
  let remote = existing, body
  if (file) {
    assert.equal(statSync(file).mode & 0o777,0o600)
    try { const {ip,port,username,password}=JSON.parse(readFileSync(file,'utf8'));body={ip,port,username,password,pool} }
    catch { throw new Error('SSH 文件读取或格式错误') }
  }
  if (!remote) {
    assert.ok(body,'缺少 OPENSANDBOX_SSH_FILE')
    const job = await admin.ui(path,body)
    assert.equal(job.status,'installing')
    assert.equal(job.pool,pool)
    remote = job.node
  }
  assert.ok(remote)
  const detail = path+'/'+encodeURIComponent(remote)
  await denied(request('/admin/api/'+detail,tenant.login))
  await until(async()=>{
    const job = await admin.ui(detail)
    assert.ok(job.node===remote && job.pool===pool)
    assert.ok(['installing','ready'].includes(job.status),'SSH 安装失败或状态异常')
    if (job.status==='ready') return true
    await sleep(1800)
  },'SSH 节点接入',600)
  if (body) {
    await assert.rejects(admin.ui(path,body),e=>e.status===409)
    console.log('PASS SSH 重复接入拒绝')
  } else console.log('SKIP 无 SSH 文件，未测重复接入')
  const hosts = await nodes()
  assert.ok(hosts.length===2 && hosts.some(n=>n.id===remote) &&
    hosts.every(n=>n.online && n.schedulable && n.mode==='ready' && !n.allocated.active))
  console.log('PASS SSH 接入权限与双节点就绪')

  const first = await create('first')
  const a = (await session(first)).node
  assert.ok(hosts.some(n=>n.id===a))
  stopped = a
  await mode(a,'paused')
  await verify(first,'first')
  const second = await create('second')
  const b = (await session(second)).node
  assert.ok(hosts.some(n=>n.id===b && b!==a))
  assert.equal((await session(first)).node,a)
  await verify(second,'second')
  console.log('PASS 官方 SDK 停调后新建切换节点，原会话仍可执行')
  await mode(a,'ready')
  stopped = undefined

  const [box,label] = a===remote ? [first,'first'] : [second,'second']
  assert.equal(await box.pause(),true)
  assert.equal((await session(box)).state,'paused')
  const resumed = await Sandbox.connect(box.sandboxId,opts)
  assert.equal(resumed.sandboxId,box.sandboxId)
  await verify(resumed,label)
  console.log('PASS SSH 节点会话暂停、恢复与文件接续')
} finally {
  const results = await Promise.allSettled([
    ...(stopped?[mode(stopped,'ready')]:[]), ...boxes.map(id=>tenant.remove(id))
  ])
  await Promise.all([tenant.logout(),admin.logout(),viewer.logout()])
  assert.ok(results.every(r=>r.status==='fulfilled'),'节点恢复或沙箱清理失败')
}
