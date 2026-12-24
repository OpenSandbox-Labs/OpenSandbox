// 在已开启透明网络的专用 Linux Worker 上运行，只访问公开 DNS 和 HTTPS。
import { Sandbox } from 'e2b'
import { client, assert } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const { api, opts } = await client()
const transparent = { tcp: ['1.1.1.1:443'], dns: '1.1.1.1' }
for (const network of [
  { transparent: { tcp: ['169.254.169.254:80'] } },
  { transparent: { udp: ['8.8.8.8:53'] } },
  { transparent, allowOut: ['example.org'] }
]) await assert.rejects(api('/sandboxes', { network }), e => e.status === 400)
const { sandboxID } = await api('/sandboxes', { network: { transparent }, timeout: 180 })
try {
  const box = await Sandbox.connect(sandboxID, opts)
  const run = async command => (await box.commands.run(command, { timeoutMs: 30000 })).stdout.trim()
  assert.equal(await run('cat /etc/resolv.conf'), 'nameserver 1.1.1.1')
  assert.equal(await run('printf %s "$http_proxy"'), '')
  assert.equal(await run('curl -q -fsS --max-time 15 -o /dev/null -w "%{http_code}" https://1.1.1.1/cdn-cgi/trace'), '200')
  assert.match(await run('node -e "require(\'dns\').resolve4(\'example.org\',(e,a)=>{if(e)throw e;console.log(a[0])})"'), /^\d+\./)
  assert.equal(await run('curl -q -s --max-time 3 -o /dev/null http://1.1.1.1/ && echo open || echo blocked'), 'blocked')
  await assert.rejects(box.updateNetwork({ allowOut: ['example.org'] }))
  console.log('PASS 透明网络 TCP、UDP DNS、未授权端口与代理变更拒绝')
} finally {
  await api('/sandboxes/' + sandboxID, undefined, 'DELETE')
}
