// 在已开启透明网络的专用 Linux Worker 上运行，只访问公开 DNS 和 HTTPS。
import { Sandbox } from 'e2b'
import { client, assert } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const { api, opts } = await client()
const transparent = { tcp: ['1.1.1.1:443'], dns: '1.1.1.1' }
for (const network of [
  { transparent: { tcp: ['169.254.169.254:80'] } },
  { transparent: { udp: ['8.8.8.8:53'] } },
  { transparent: { ...transparent, dnsZones: ['example.org/8.8.8.8'] } },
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

// 仅用随机值验证代理注入。原生链路可独立连接，代理撤权不改变既有原生 ACL。
const marker = (await import('node:crypto')).randomUUID()
const hybrid = {
  transparent: { tcp: ['1.1.1.0/24:443'], proxy: true, maxConnections: 32, newConnectionsPerSecond: 20,
    uploadBytesPerSecond: 1048576, downloadBytesPerSecond: 1048576 },
  allowOut: ['httpbingo.org:443'],
  rules: { 'httpbingo.org:443': [{ transform: { headers: { 'X-OpenSandbox-Test': marker } } }] }
}
const { sandboxID: sid } = await api('/sandboxes', { network: hybrid, timeout: 180 })
try {
  const box = await Sandbox.connect(sid, opts)
  const run = async command => (await box.commands.run(command, { timeoutMs: 35000 })).stdout.trim()
  const native = "curl -q --noproxy '*' -fsS --max-time 15 -o /dev/null -w '%{http_code}' https://1.1.1.1/cdn-cgi/trace"
  const proxy = 'curl -q -fsS --max-time 25 https://httpbingo.org/headers'
  assert.equal(await run(native), '200')
  assert.ok((await run(proxy)).includes(marker))
  assert.equal((await api('/sandboxes/' + sid + '/network')).mode, 'hybrid')
  await api('/sandboxes/' + sid + '/network', { allowOut: ['*.httpbingo.org:443'] }, 'PUT')
  assert.equal(await run(proxy + ' >/dev/null && echo open || echo blocked'), 'blocked')
  assert.equal(await run(native), '200')
  await api('/sandboxes/' + sid + '/network', { transparent: { tcp: [] } }, 'PUT')
  assert.equal(await run(native + ' >/dev/null && echo open || echo blocked'), 'blocked')
  const report = await api('/sandboxes/' + sid + '/network')
  assert.ok(report.nativeCounters.sent.bytes > 0 && report.nativeCounters.received.bytes > 0)
  assert.ok(report.nativeCounters.denied.packets > 0)
  assert.ok(report.recent.some(event => event.action === 'native_policy_update'))
  await api('/sandboxes/' + sid + '/network', { transparent: { tcp: ['1.1.1.1:443'] } }, 'PUT')
  assert.equal(await run(native), '200')
  console.log('PASS 混合网络 CIDR、指定端口代理注入、通配域名不含根域、独立撤权')
} finally {
  await api('/sandboxes/' + sid, undefined, 'DELETE')
}

// 需要 Worker 安装 dnsmasq。先验证允许项再验证拒绝，避免将解析服务整体故障视为通过。
const dnsPolicy = { dns: '1.1.1.1', dnsZones: ['example.org'] }
const { sandboxID: dnsID } = await api('/sandboxes', { network: { transparent: dnsPolicy }, timeout: 180 })
try {
  const box = await Sandbox.connect(dnsID, opts)
  const query = async host => (await box.commands.run(`node -e "require('dns').resolve4('${host}',(e,a)=>console.log(e?e.code:a[0]))"`, { timeoutMs: 30000 })).stdout.trim()
  assert.match(await query('example.org'), /^\d+\./)
  assert.match(await query('example.org'), /^\d+\./)
  assert.match(await query('example.com'), /^(ENOTFOUND|ENODATA|EREFUSED)$/)
  const { nativeCounters } = await api('/sandboxes/' + dnsID + '/network')
  assert.ok(nativeCounters.dnsQueries.packets >= 3 && nativeCounters.dnsResponses.packets >= 3)
  console.log('PASS DNS 区域许可、重复查询、越界拒绝及流量计数')
} finally {
  await api('/sandboxes/' + dnsID, undefined, 'DELETE')
}
