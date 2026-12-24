import { Sandbox } from '@e2b/code-interpreter'
import assert from 'node:assert/strict'

const apiUrl = process.env.E2B_API_URL
const apiKey = process.env.E2B_API_KEY
assert(apiUrl && apiKey)
const opts = { apiUrl, sandboxUrl: apiUrl, apiKey, timeoutMs: 300000, requestTimeoutMs: 240000 }
const js = { language: 'javascript' }
const start = Date.now()

// 只记录本次操作选出的结果，避免输出 SDK 连接对象里的凭据。
async function step(action, pick = String) {
  const result = await action()
  const code = action.toString().replace(/^\(\) => /, 'await ')
  console.log(JSON.stringify({ ms: Date.now() - start, code, output: pick(result) }))
  return result
}

let box = await step(() => Sandbox.create('code-interpreter-v1', opts), b => b.sandboxId)
const id = box.sandboxId
try {
  await step(() => box.files.write('/home/user/probe.txt', 'opensandbox-ok'), f => f.path)
  const probe = await step(() => box.commands.run('cat /home/user/probe.txt'), r => r.stdout)
  assert.equal(probe.stdout, 'opensandbox-ok')
  // 变量只留在解释器内存中，恢复后独立验证内存和工作盘。
  const init = await step(() => box.runCode('const counter = 41; counter', js), r => r.text)
  assert.equal(init.text, '41')
  assert(await step(() => box.pause({ mode: 'full', requestTimeoutMs: 230000 })))
  box = await step(() => Sandbox.connect(id, opts), b => b.sandboxId)
  assert.equal(box.sandboxId, id)
  const resumed = await step(() => box.runCode('counter + 1', js), r => r.text)
  assert.equal(resumed.text, '42')
  assert.equal(await step(() => box.files.read('/home/user/probe.txt')), probe.stdout)
  const check = await step(() => box.commands.run('test "$(cat /home/user/probe.txt)" = opensandbox-ok && echo verified'), r => r.stdout.trim())
  assert.equal(check.stdout.trim(), 'verified')
} finally {
  // 即使恢复失败也能按原实例 ID 清理。
  assert(await step(() => Sandbox.kill(id, opts)))
}
