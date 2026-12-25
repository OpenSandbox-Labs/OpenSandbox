import assert from 'node:assert/strict'
import { Sandbox } from 'e2b'
import { opts } from '../options.mjs'

const box = await Sandbox.create('base', opts)
try {
  // 用文件控制任务结束时机，确保重新连接时进程仍在运行。
  const job = await box.commands.run(`echo started > job.log
while [ ! -f finish ]; do sleep 1; done
echo completed >> job.log
cat job.log`, { background: true, timeoutMs: 30000 })
  await job.disconnect()
  const resumed = await Sandbox.connect(box.sandboxId, opts)
  const handle = await resumed.commands.connect(job.pid, { timeoutMs: 30000 })
  await resumed.files.write('finish', 'ok')
  const result = await handle.wait()
  assert.equal(result.exitCode, 0)
  assert.equal(result.stdout.trim(), 'started\ncompleted')
  assert.equal(await resumed.files.read('job.log'), result.stdout)
  console.log(result.stdout.trim())
} finally {
  await box.kill()
}
