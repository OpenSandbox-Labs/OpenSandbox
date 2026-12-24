import assert from 'node:assert/strict'
import { Sandbox as CoreSandbox } from 'e2b'
import { Sandbox, CommandExitError } from '@e2b/code-interpreter'

const url = process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789'
const apiKey = process.env.E2B_API_KEY
if (!apiKey) throw new Error('缺少 E2B_API_KEY')
const opts = { apiKey, apiUrl: url, sandboxUrl: url, requestTimeoutMs: 30_000 }
const box = await Sandbox.create('code-interpreter-v1', {
  ...opts, timeoutMs: 120_000, lifecycle: { onTimeout: 'pause', autoResume: true }
})
try {
  await box.files.write('items.txt', '120\n80\n60\n')
  const job = await box.commands.run('wc -l < items.txt > count.txt', { timeoutMs: 15_000 })
  assert.equal(job.exitCode, 0)
  await assert.rejects(box.commands.run('exit 17'),
    e => e instanceof CommandExitError && e.exitCode === 17)
  const code = await box.runCode('const saved = 3; saved', { language: 'javascript' })
  assert.equal(code.text, '3')
  assert.equal(await box.pause(), true)
  const same = await CoreSandbox.connect(box.sandboxId, { ...opts, timeoutMs: 120_000 })
  await same.setTimeout(180_000)
  const count = (await same.files.read('count.txt')).trim()
  const resumed = await Sandbox.connect(box.sandboxId, opts)
  assert.equal((await resumed.runCode('saved', { language: 'javascript' })).text, count)
  console.log('count=' + count)
} finally {
  await box.kill()
}
