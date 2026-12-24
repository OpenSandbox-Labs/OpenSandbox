// 只在隔离的本机 E2E 命名空间破坏本次规则的密文，验证损坏回退与回收。
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { randomBytes } from 'node:crypto'
import { join } from 'node:path'
import { assert, client, until } from './runtime.mjs'

const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_NODE: node='node-local' } = process.env
assert.match(ns, /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_EXECUTOR || 'local', 'local')
const owner = await client()
const baseline = await owner.quota()
const template = await owner.ui('templates', { name:'seed-'+randomBytes(5).toString('hex'), cpuCount:0.5,
  startCommand:'echo initialized >> launches', readyCommand:'grep -q initialized launches' })
const path = 'templates/'+template.id
const warm = path+'/prewarm'
const sessions = []
async function claim() {
  const box = await owner.api('/sandboxes', { templateID:template.id, timeout:300 })
  sessions.push(box.sandboxID)
  assert.equal(box.startup.layer,'warm')
  return box
}
async function shell(box,code) {
  const result = await owner.ui('sandboxes/'+box.sandboxID+'/tool',{type:'shell',code})
  assert.equal(result.exitCode,0)
  return Buffer.from(result.stdout,'base64').toString()
}
try {
  const {rule} = await owner.ui(warm,{minIdle:0,maxIdle:2,ttlSeconds:300})
  assert.match(rule.id,/^warm-[a-f0-9]{20}$/)
  const dir = join(state,'runs',ns,'worker',node,'seeds',rule.id)
  const memory = join(dir,'checkpoint','memory.enc')
  const first = await claim()
  const second = await claim()
  assert.deepEqual([first.startup.seed,second.startup.seed].sort(),['built','restored'])
  assert.notEqual(first.sandboxID,second.sandboxID)
  assert.equal(await shell(first,'echo private > one; cat launches'),'initialized\n')
  assert.equal(await shell(second,'test ! -e one && cat launches'),'initialized\n')
  assert.equal(await shell(first,'cat one'),'private\n')
  await Promise.all(sessions.map(sid=>owner.remove(sid)))
  sessions.length=0
  const bytes = readFileSync(memory)
  assert.ok(bytes.length>128)
  bytes[bytes.length-1]^=1
  writeFileSync(memory,bytes)
  await owner.ui(warm+'/scale',{expectedRule:rule.id,expectedRevision:rule.revision??0,replicas:1})
  await until(async()=> (await owner.ui(warm)).idle===1,'损坏后冷启动',90)
  const recovered = await claim()
  assert.equal(recovered.startup.seed,'fallback')
  assert.equal(await shell(recovered,'test ! -e one && cat launches'),'initialized\n')
  await owner.ui(warm,undefined,'DELETE')
  await until(()=>!existsSync(dir),'删除规则后回收加密种子',90)
  assert.equal(await shell(recovered,'cat launches'),'initialized\n')
  console.log('PASS gVisor 空白检查点首次构建、跨实例恢复、工作盘隔离、初始化一次、密文损坏冷启动、规则回收')
} finally {
  await Promise.all(sessions.map(sid=>owner.remove(sid)))
  await owner.ui(path,undefined,'DELETE')
  await until(async()=> (await owner.quota()).active===baseline.active,'释放预热配额',90)
  await owner.logout()
}
