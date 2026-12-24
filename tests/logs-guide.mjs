// 仅使用隔离工作区，配置复原后仍能按已删除实例检索历史输出。
import { Sandbox } from 'e2b'
import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE ?? '', /^opensandbox_test_[a-f0-9]{12}$/)
const [me, other] = await Promise.all([client(), client('other')])
const configure = enabled => me.ui('runtime-logs', { templateID: 'base', enabled }, 'PUT')
const original = await me.ui('runtime-logs')
assert.equal(original.retentionDays, 7)
const box = await Sandbox.create('base', { ...me.opts, timeoutMs: 180000 })
const path = 'runtime-logs?sandboxID=' + box.sandboxId
try {
  await configure(false)
  await box.commands.run('printf before')
  assert.deepEqual((await me.ui(path)).logs, [])
  await configure(true)
  assert.ok((await me.ui(path)).templates.includes('base'))
  await box.commands.run("printf 'hello\\nAuthorization: Bearer masked-value\\n'; printf diagnostic >&2")
  const { logs } = await me.ui(path)
  assert.ok(logs.some(r => r.stream === 'stdout' && r.text.includes('hello')))
  assert.ok(logs.some(r => r.stream === 'stderr' && r.text.includes('diagnostic')))
  assert.ok(logs.every(r => r.sandboxID === box.sandboxId && r.templateID === 'base'))
  assert.ok(!JSON.stringify(logs).includes('masked-value'))
  assert.deepEqual((await other.ui(path)).logs, [])
  assert.deepEqual((await me.ui(path + '&templateID=node')).logs, [])
  assert.deepEqual((await me.ui(path + '&end=1')).logs, [])
  await assert.rejects(me.ui(path + '&start=2&end=1'), err => err.status === 400)
  await configure(false)
  await box.commands.run('printf after')
  await me.remove(box.sandboxId)
  assert.deepEqual((await me.ui(path)).logs, logs)
  console.log('命令日志开关、脱敏、按时间和模板筛选、跨租户隔离、删除后检索通过')
} finally {
  await configure(original.templates.includes('base'))
  await me.remove(box.sandboxId)
  await Promise.all([me.logout(), other.logout()])
}
