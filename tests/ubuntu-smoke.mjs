import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'

const env = process.env
const url = 'http://127.0.0.1:' + env.OPENSANDBOX_PORT
const mode='本机 gVisor'
function execution(id) {
  assert.match(id,/^rl-[a-f0-9]{20}$/)
  const group='/sys/fs/cgroup/'+id
  assert.match(readFileSync(group+'/cgroup.events','utf8'),/^populated 1$/m)
  return readFileSync(group+'/cgroup.procs','utf8').trim()
}

let step = '读取部署配置'
try {
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+$/)
  const apiKey = readFileSync(join(env.OPENSANDBOX_STATE || '.state', 'demo.key'), 'utf8').trim()
  assert.ok(apiKey)
  const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 240000 }
  step = '创建沙箱'
  const box = await Sandbox.create('code-interpreter-v1', { ...opts, timeoutMs: 600000 })
  const id = box.sandboxId
  try {
    step = '检查执行环境'
    const before = execution(id)
    step = '写入文件并执行命令'
    const file = '/home/user/ubuntu-smoke.txt'
    const value = randomUUID()
    await box.files.write(file, value)
    assert.equal((await box.commands.run('cat ' + file)).stdout, value)
    step = '暂停沙箱'
    assert.ok(await box.pause())
    assert.equal((await box.getInfo()).state, 'paused')
    step = '恢复沙箱并检查文件'
    const resumed = await Sandbox.connect(id, opts)
    assert.equal(resumed.sandboxId, id)
    assert.equal(await resumed.files.read(file), value)
    step = '检查恢复后的执行环境'
    assert.notEqual(execution(id), before)
  } finally {
    // 即使暂停后恢复失败，也能按原 ID 释放实例。
    try {
      assert.ok(await Sandbox.kill(id, opts))
    } catch {
      console.error('测试沙箱清理失败', id)
      process.exitCode = 1
    }
  }
  if (!process.exitCode) console.log(mode,'验证通过，命令执行、暂停、恢复、文件接续及清理均成功')
} catch {
  // SDK 异常可能包含请求信息，只记录失败阶段。
  console.error(mode,'验证失败', step)
  process.exitCode = 1
}
