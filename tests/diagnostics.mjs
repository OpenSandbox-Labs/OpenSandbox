import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { Sandbox } from 'e2b'
import { assert, client, root, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const owner = await client()
const other = await client('other')
const box = await Sandbox.create('base', { ...owner.opts, timeoutMs: 180000 })
const sid = box.sandboxId
async function sample(user, count = 1) {
  const { stdout } = await promisify(execFile)('client/target/debug/opensandboxctl',
    ['diagnostics', sid, '--count', String(count), '--interval', '1'],
    { env: { OPENSANDBOX_URL: root, E2B_API_KEY: user.opts.apiKey }, timeout: 45000 })
  assert.ok(!stdout.includes(user.opts.apiKey) && !stdout.includes('PRIVATE_ARGUMENT'))
  return stdout.trim().split('\n').map(line => JSON.parse(line).data)
}
try {
  await assert.rejects(sample(other), e => [403, 404].includes(JSON.parse(e.stderr).status))
  const task = await box.commands.run('sleep 120 # PRIVATE_ARGUMENT', { background: true, timeoutMs: 130000 })
  const snapshots = await sample(owner, 2)
  assert.equal(snapshots.length, 2)
  for (const s of snapshots) {
    assert.equal(s.sandboxID, sid)
    assert.equal(s.network.mode, 'isolated')
    assert.equal(s.network.downloadedBytes, null)
    assert.ok(s.processes.some(p => p.pid === task.pid && p.running && !p.config))
  }
  const resources = await until(async () => (await sample(owner))[0].resources, '资源采样', 40)
  for (const field of ['cpuUsedPct', 'memUsed', 'memTotal', 'diskUsed', 'diskTotal']) {
    assert.ok(Number.isFinite(resources[field]), field)
  }
  await task.kill()
  await owner.api('/sandboxes/' + sid + '/pause', {})
  const [paused] = await sample(owner)
  assert.equal(paused.state, 'paused')
  assert.equal(paused.processes, null)
  assert.equal(paused.resources, null)
  assert.equal((await owner.api('/sandboxes/' + sid)).state, 'paused')
  console.log('PASS 连续进程和资源诊断、网络模式、隐私、跨租户拒绝、暂停不唤醒')
} finally {
  await owner.remove(sid)
}
