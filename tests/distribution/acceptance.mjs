// 在隔离的多机验收环境独占运行。排空会影响整个节点，先核对节点上只有本轮实例。
import { randomUUID } from 'node:crypto'
import { assert, client, request, root } from '../runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const sessions = [], ids = new Set()
let admin, tenant, draining
const nodes = async () => (await admin.ui('pools')).flatMap(pool => pool.nodes)
const node = async id => (await nodes()).find(n => n.id === id)
const reason = '分发多机验收'
const connect = async role => {
  const session = await client(role)
  sessions.push(session)
  return session
}

// /execute 是逐行 JSON 流。只校验预期结果，不将访问令牌、原始响应或异常帧写入日志。
async function execute(box, code, expected) {
  const reply = await fetch(root + '/execute', {
    method: 'POST', redirect: 'error', signal: AbortSignal.timeout(30000),
    headers: {
      'content-type': 'application/json', 'e2b-sandbox-id': box.sandboxID,
      'x-access-token': box.envdAccessToken, 'e2b-traffic-access-token': box.trafficAccessToken
    },
    body: JSON.stringify({language:'javascript', code, seconds:10})
  })
  assert.equal(reply.status, 200)
  const frames = (await reply.text()).trim().split('\n').filter(Boolean).map(line => JSON.parse(line))
  assert.ok(frames.at(-1)?.status === 'ok' && frames.some(f => f.type === 'result' && f.text === expected),
    '解释器状态或结果不符合预期')
}

async function restoreNode() {
  if (!draining) return
  const {id, revision} = draining
  const current = await node(id)
  // 仅撤销本次排空产生的版本，避免覆盖另一位管理员后续变更。
  if (current.mode !== 'ready') {
    assert.ok(current.mode === 'draining' && current.revision === revision + 1, '节点配置已变化，请核查调度状态')
    await admin.ui('nodes/' + id, {mode:'ready', revision:current.revision, reason}, 'PATCH')
    assert.equal((await node(id)).mode, 'ready')
  }
  draining = undefined
}

try {
  tenant = await connect('demo')
  admin = await connect('admin')
  const viewer = await connect('viewer')
  const ready = (await nodes()).filter(n => n.online && n.mode === 'ready').map(n => n.id)
  assert.ok(ready.length >= 3, '至少需要三个可调度节点')
  const path = 'distribution/nodes/' + encodeURIComponent(ready[0])
  const command = {action:'resume'}
  await assert.rejects(request('/admin/api/' + path, tenant.login, command), e => [401,403].includes(e.status))
  await assert.rejects(viewer.ui(path, command), e => e.status === 403)
  console.log('PASS 租户和只读运维均无法下发分发命令')

  const box = await tenant.api('/sandboxes', {timeout:600}, 'POST', {'Idempotency-Key':randomUUID()})
  const id = box.sandboxID
  assert.ok(id)
  ids.add(id)
  const base = '/sandboxes/' + id
  const inspect = () => admin.ui('sandboxes/' + id)
  await execute(box, 'let counter = 40; ++counter', '41')
  await tenant.api(base + '/pause', {})
  const paused = await inspect()
  assert.equal(paused.state, 'paused')
  assert.equal(paused.pauseMode, 'full')
  const parent = await tenant.api(base + '/resume', {timeout:600})
  assert.equal(parent.sandboxID, id)
  await execute(parent, '++counter', '42')
  console.log('PASS 默认模板创建、执行、完整暂停及恢复后内存连续')

  const [branch] = await tenant.api(base + '/fork', {count:1}, 'POST', {'Idempotency-Key':randomUUID()})
  const child = branch?.sandbox
  assert.ok(child?.sandboxID && child.sandboxID !== id, '未创建独立分支')
  ids.add(child.sandboxID)
  await execute(child, 'counter += 10', '52')
  await execute(parent, 'counter', '42')
  await tenant.remove(child.sandboxID)
  ids.delete(child.sandboxID)
  console.log('PASS Fork 继承内存，子实例写入与父实例隔离')

  const source = (await inspect()).node
  assert.ok(ready.includes(source))
  const current = await node(source)
  assert.equal(current.mode, 'ready')
  const residents = await admin.ui('sandboxes?q=' + encodeURIComponent(source))
  assert.ok(residents.length === 1 && residents[0].sandboxID === id, '源节点有其他实例，拒绝排空')
  draining = current
  const result = await admin.ui('nodes/' + source + '/drain', {
    revision:current.revision, confirm:source, migrate:true, reason
  })
  assert.ok(result.migrated.includes(id), '排空未完成实例迁移')
  const moved = await inspect()
  assert.ok(moved.state === 'running' && moved.node !== source && ready.includes(moved.node))
  await execute(parent, '++counter', '43')
  await restoreNode()
  console.log('PASS 跨节点迁移后原会话继续执行，源节点恢复调度', source, '->', moved.node)
} finally {
  const cleanup = await Promise.allSettled([restoreNode(), ...[...ids].map(id => tenant.remove(id))])
  const logout = await Promise.allSettled(sessions.map(s => s.logout()))
  for (const task of [...cleanup, ...logout]) if (task.status === 'rejected') throw task.reason
}
