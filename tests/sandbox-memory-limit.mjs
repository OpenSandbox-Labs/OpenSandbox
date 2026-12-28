// 只给测试实例分配内存，不覆盖宿主心跳。硬限制、OOM 和告警分别从内核与租户接口取证。
import { readFileSync } from 'node:fs'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save, until } from './runtime.mjs'
import { waitForHealthyNode } from './cost-node.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const user = await client(), admin = await client('admin')
assert.equal((await user.ui('me')).autoscalingEngine, 'local-cgroup')
const min = {cpuCount: .5, memoryMB: 512}, max = {...min, memoryMB: 768}
const report = {passed: false}
const mib = 1048576

// 让进程先完成启动再计算分配量，避免把 Node 和 runsc 开销算进最后的安全余量。
const load = `
const fs = require('node:fs'), chunks = []
let allocated = 0, acknowledged
setInterval(() => {
  const target = Number(fs.readFileSync('target', 'utf8'))
  if (target > allocated) {
    chunks.push(Buffer.alloc((target - allocated) * 1048576, 7))
    allocated = target
  }
  if (acknowledged === allocated) return
  acknowledged = allocated
  fs.writeFileSync('ack.tmp', String(allocated))
  // 每次分配发布独立的确认文件，轮询时替换同一路径会触发 SDK 的文件版本冲突。
  fs.renameSync('ack.tmp', 'ack-' + allocated)
}, 100)`

async function exercise(elastic) {
  await waitForHealthyNode(admin)
  const {sandboxID: sid} = await user.api('/sandboxes', {
    ...(elastic ? {autoscaling: {min, max}} : min), diskSizeMB: 64, timeout: 300, idleSeconds: 300
  })
  const read = name => readFileSync('/sys/fs/cgroup/' + sid + '/memory.' + name, 'utf8').trim()
  const current = () => Number(read('current')) / mib
  const limit = () => Number(read('max')) / mib
  const alarms = async () => (await user.ui('incidents?q=' + sid))
    .filter(i => i.sid === sid && i.reason === 'sandbox_memory_limit')
  const result = report[elastic ? 'elastic' : 'fixed'] = {sid}
  try {
    const box = await Sandbox.connect(sid, {...user.opts, timeoutMs: 300000})
    const write = value => box.files.write('/home/user/target', String(value))
    await write(0)
    await box.files.write('/home/user/load.cjs', load)
    const job = await box.commands.run('exec node load.cjs', {background: true, timeoutMs: 0})
    await job.disconnect()
    async function confirmed(mb) {
      const marker = '/home/user/ack-' + mb
      await until(() => box.files.exists(marker), '等待分配 ' + mb + ' MiB')
      assert.equal(await box.files.read(marker), String(mb))
    }
    await confirmed(0)
    let allocated = 0
    async function fill(mb) {
      assert.equal(limit(), mb)
      allocated += Math.floor(mb * .92 - current())
      assert.ok(allocated > 0)
      await write(allocated)
      await confirmed(allocated)
    }
    await fill(min.memoryMB)
    if (elastic) {
      result.grownMB = await until(() => limit() === max.memoryMB && limit(), '授权范围内扩容', 30)
      // 调度短时受阻可产生“扩容尚未生效”，扩容后下一次采样必须将其关闭。
      await until(async () => !(await alarms()).some(i => i.state === 'open'), '扩容后解除上限告警', 30)
      const earlier = await alarms()
      assert(earlier.every(i => i.state === 'resolved' && i.message.includes('扩容尚未生效')))
      result.delayed = earlier.length
      await fill(max.memoryMB)
    }
    const warning = await until(async () => (await alarms()).find(i => i.state === 'open'), '实例内存上限告警', 30)
    assert.equal(warning.severity, 'warning')
    assert.match(warning.message, /已达授权上限/)
    result.limitMB = limit()
    result.usedMB = current()
    assert.equal(result.limitMB, elastic ? max.memoryMB : min.memoryMB)
    assert.match(read('events'), /^oom_kill 0$/m)
    assert.equal((await user.api('/sandboxes/' + sid)).state, 'running')
    await box.commands.kill(job.pid)
    await until(async () => (await alarms()).some(i => i.id === warning.id && i.state === 'resolved'), '释放内存后恢复', 30)
    result.resolved = true
  } finally {
    await user.remove(sid)
  }
}
try {
  await exercise(true)
  await exercise(false)
  report.passed = true
  console.log('PASS 单沙箱内存扩容、到顶告警、固定规格保护和恢复', report)
} finally {
  save('sandbox-memory-limit', report)
  await Promise.all([user.logout(),admin.logout()])
}
