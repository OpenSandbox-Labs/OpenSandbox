// 使用与 network-sdk 一致的公开回显站点，不发送业务数据或凭据。
import { Sandbox } from 'e2b'
import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const { opts } = await client()
const box = await Sandbox.create('base', { ...opts, timeoutMs: 180000 })
try {
  const run = async command => (await box.commands.run(command, { timeoutMs: 35000 })).stdout.trim()
  assert.equal(await run('printf "%s" "$http_proxy"'), '')
  const task = await box.commands.run('sleep 120', { background: true, timeoutMs: 130000 })
  const code = 'curl -q -sS --max-time 25 -o /dev/null -w "%{http_code}" '
  await box.updateNetwork({ allowOut: ['httpbingo.org'] })
  // 不轮询重试，直接验证更新后的第一条命令已具备可用的 TLS 信任链。
  assert.equal(await run(code + 'https://httpbingo.org/headers'), '200')
  assert.equal(await run(code + 'http://httpbingo.org/headers'), '200')
  assert.ok((await box.commands.list()).some(p => p.pid === task.pid))
  await box.updateNetwork({ allowOut: [], denyOut: ['0.0.0.0/0'] })
  assert.equal(await run(code + 'http://httpbingo.org/headers'), '403')
  await task.kill()
  console.log('PASS 首次动态开启 HTTP/HTTPS、原进程延续与出网撤销')
} finally {
  await box.kill()
}
