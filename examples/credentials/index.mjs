import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { Sandbox } from 'e2b'
import { opts } from '../options.mjs'

// 回显站能读到请求头，只使用无权限的随机值，禁止替换为业务凭据。
const token = randomUUID()
const host = 'httpbingo.org'
const box = await Sandbox.create('base', {
  ...opts, timeoutMs: 180000, allowInternetAccess: false,
  network: {
    allowOut: [host], denyOut: ['0.0.0.0/0'],
    rules: { [host + ':443']: [{ transform: { headers: { Authorization: 'Bearer ' + token } } }] }
  }
})
try {
  assert.ok(!(await box.commands.run('env')).stdout.includes(token))
  assert.ok(!JSON.stringify(await box.getInfo()).includes(token))
  const { stdout } = await box.commands.run(
    'curl -q -fsS --http1.1 --max-time 25 https://httpbingo.org/headers',
    { timeoutMs: 35000 }
  )
  const { headers } = JSON.parse(stdout)
  assert.ok(Object.entries(headers).some(([k, v]) =>
    k.toLowerCase() === 'authorization' && v[0] === 'Bearer ' + token))
  console.log('PASS proxy injected the test header without an environment variable')
} finally {
  await box.kill()
}
