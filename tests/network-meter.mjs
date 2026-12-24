// 同一实例两个并行请求共享下载额度，流量只包含公开测试数据。
import { Sandbox } from 'e2b'
import { assert, client, timed } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const { opts, api, ui } = await client()
const other = await client('other')
const box = await Sandbox.create('base', { ...opts, timeoutMs: 180000 })
try {
  const path = 'sandboxes/' + box.sandboxId + '/network'
  const update = body => api('/' + path, body, 'PUT')
  const read = () => ui(path)
  assert.equal((await read()).mode, 'isolated')
  await assert.rejects(other.ui(path), e => [403, 404].includes(e.status))
  for (const body of [{ uploadBytesPerSecond: -1 }, { downloadBytesPerSecond: 0.1 },
    { transparent: { dns: '1.1.1.1' } }]) {
    await assert.rejects(update(body), e => e.status === 400)
  }
  await update({ allowOut: ['httpbingo.org'], downloadBytesPerSecond: 4096 })
  const get = 'curl -q -fsS --max-time 25 -o /dev/null https://httpbingo.org/bytes/8192'
  const [, elapsed] = await timed(() => box.commands.run(
    get + ' & first=$!; ' + get + ' && wait "$first"', { timeoutMs: 55000 }))
  const stats = await read()
  assert.equal(stats.mode, 'proxy')
  assert.equal(stats.downloadedBytes, 16384)
  assert.ok(elapsed >= 3900 && stats.throttleMillis >= 3900)
  assert.ok(stats.recent.some(event => event.action === 'outbound_allowed'))
  await update({ downloadBytesPerSecond: 0, uploadBytesPerSecond: 4096 })
  const posted = await box.commands.run('yes a | head -c 2048 | curl -q -sS --max-time 25 --header "Content-Type: text/plain" --data-binary @- -w "%{http_code}" https://httpbingo.org/post', { timeoutMs: 35000 })
  assert.equal(posted.stdout.slice(-3), "200", posted.stdout.slice(0, 120))
  const after = await read()
  assert.equal(after.uploadedBytes, 2048)
  assert.ok(after.throttleMillis >= stats.throttleMillis + 450)
  console.log('PASS 会话共享上下行速率、流量诊断和跨租户隔离', elapsed)
} finally {
  await box.kill()
}
