// 在隔离的双机环境执行。只回收本轮沙箱，保留已接入的 Worker 供复测。
import { Sandbox } from '@e2b/code-interpreter'
import { readFileSync, statSync } from 'node:fs'
import { assert, client, request, sleep, until } from './runtime.mjs'

const { OPENSANDBOX_SSH_FILE:file, OPENSANDBOX_SSH_NODE:remote } = process.env
assert.match(process.env.OPENSANDBOX_NAMESPACE || "", /^opensandbox_test_[a-f0-9]{12}$/)
const pool = process.env.OPENSANDBOX_SSH_TEST_POOL, path = 'workers/ssh'
const admin = await client('admin'), tenant = await client(), viewer = await client('viewer')
const opts = {...tenant.opts, timeoutMs:300000, requestTimeoutMs:90000}
const boxes = []
const nodes = async () => (await admin.ui('pools')).filter(p=>[pool,'pool-local'].includes(p.id)).flatMap(p=>p.nodes)
const session = box => admin.ui('sandboxes/'+box.sandboxId)
const denied = promise => assert.rejects(promise,e=>[401,403].includes(e.status))
async function mode(id,mode) {
  const {revision} = (await nodes()).find(n=>n.id===id)
  await admin.ui('nodes/'+id,{revision,mode,reason:'SSH 双机停调验收'},'PATCH')
}
const js = async (box,code) => (await box.runCode(code,{language:'javascript'})).text
async function verify(box) {
  assert.equal((await box.commands.run('cat /home/user/proof')).stdout,'remote')
  assert.equal(await box.files.read('/home/user/proof'),'remote')
}

let stopped, failure
try {
  // 权限验证用空载荷，避免把真实密码交给非管理员会话。
  await denied(request('/admin/api/'+path,{},{}))
  await denied(request('/admin/api/'+path,tenant.login,{}))
  await denied(viewer.ui(path,{}))
  assert.match(remote,/^ssh-[a-f0-9]{20}$/)
  assert.match(pool,/^pool-[a-f0-9]{20}$/)
  assert.equal(statSync(file).mode & 0o777,0o600)
  let body
  try {
    const {ip,port=22,username,password}=JSON.parse(readFileSync(file,'utf8'))
    assert.ok(ip && ip===process.env.OPENSANDBOX_DISPOSABLE_SSH_IP)
    body={ip,port,username,password,pool}
  } catch { throw new Error('SSH 文件读取或目标确认失败') }
  const detail = path+'/'+encodeURIComponent(remote)
  await denied(request('/admin/api/'+detail,tenant.login))
  await until(async()=>{
    const job = await admin.ui(detail)
    assert.ok(job.node===remote && job.pool===pool)
    assert.ok(['installing','ready'].includes(job.status),'SSH 安装失败或状态异常')
    if (job.status==='ready') return true
    await sleep(1800)
  },'SSH 节点接入',600)
  await assert.rejects(admin.ui(path,body),e=>e.status===409)
  console.log('PASS SSH 重复接入拒绝')
  const hosts = await nodes()
  assert.ok(hosts.length===2 && hosts.some(n=>n.id===remote) &&
    hosts.every(n=>n.online && n.schedulable && n.mode==='ready' && !n.allocated.active))
  console.log('PASS SSH 接入权限与双节点就绪')

  // 官方 SDK 的创建参数未透传 poolID，使用服务 API 指定池，随后用 SDK 接续。
  const local = hosts.find(n=>n.id!==remote).id
  const {sandboxID} = await tenant.api('/sandboxes',{poolID:pool,timeout:300})
  boxes.push(sandboxID)
  const box = await Sandbox.connect(sandboxID,opts)
  assert.equal((await session(box)).node,remote)
  await box.files.write('/home/user/proof','remote')
  await verify(box)
  console.log('PASS SSH 指定远端池，官方 SDK 执行命令并读写文件')

  stopped = remote
  await mode(remote,'paused')
  const second = await Sandbox.create('base',opts)
  boxes.push(second.sandboxId)
  assert.equal((await session(second)).node,local)
  assert.equal((await second.commands.run('printf local')).stdout,'local')
  assert.equal((await session(box)).node,remote)
  await verify(box)
  console.log('PASS SSH 远端停调后新建落在本机，原会话仍可执行')
  await mode(remote,'ready')
  stopped = undefined

  assert.equal(await js(box,'const saved = 41; saved'),'41')
  assert.equal(await box.pause(),true)
  assert.equal((await session(box)).state,'paused')
  const resumed = await Sandbox.connect(box.sandboxId,opts)
  assert.equal(resumed.sandboxId,box.sandboxId)
  assert.equal((await session(resumed)).node,remote)
  assert.equal(await js(resumed,'saved + 1'),'42')
  await verify(resumed)
  console.log('PASS SSH 远端暂停恢复后变量与工作盘接续')
} catch (error) {
  failure=error
} finally {
  // 远端失联时停调恢复和删除也会失败，报告需保留触发清理的原始异常。
  const results = await Promise.allSettled([
    ...(stopped?[mode(stopped,'ready')]:[]), ...boxes.map(id=>tenant.remove(id))
  ])
  results.push(...await Promise.allSettled([tenant.logout(),admin.logout(),viewer.logout()]))
  const errors=results.filter(r=>r.status==='rejected').map(r=>r.reason)
  if(failure)errors.unshift(failure)
  if(errors.length)throw new AggregateError(errors,'SSH 双机验收或清理失败')
}
