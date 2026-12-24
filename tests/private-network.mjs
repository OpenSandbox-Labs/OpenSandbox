// 两个真实工作区，调用方仅配置内网，目标服务只监听客体回环。
import { Sandbox } from 'e2b'
import { assert, client, until } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const demo = await client(), other = await client('other')
const created = []
async function create(owner, allowedPorts = []) {
  const { sandboxID } = await owner.api('/sandboxes', {
    network: { workspaceServices: true, allowedPorts }, allowInternetAccess: false, timeout: 180
  })
  created.push([owner, sandboxID])
  return Sandbox.connect(sandboxID, owner.opts)
}
try {
  const server = await create(demo, [8080])
  const caller = await create(demo)
  const outsider = await create(other)
  await server.commands.run(`node -e 'require("http").createServer((req,res)=>res.end(req.headers.authorization?"leak":req.url)).listen(8080,"127.0.0.1")'`, { background: true, timeoutMs: 160000 })
  await until(async () => (await server.commands.run("curl -q -fs --noproxy '*' http://127.0.0.1:8080/ready || true")).stdout === '/ready', '私有服务启动')
  const get = async (box, url, status = false) => (await box.commands.run(
    `curl -q -sS --max-time 12 -H 'Authorization: local' ${status ? '-o /dev/null -w "%{http_code}"' : '-f'} http://${url}`
  )).stdout
  const discover = async box => JSON.parse(await get(box, 'services.sandbox.internal/'))
  const host = server.sandboxId + '.sandbox.internal'
  assert.deepEqual(await discover(caller), [{ sandboxID: server.sandboxId, host, ports: [8080] }])
  assert.equal(await get(caller, host + ':8080/path?a=1'), '/path?a=1')
  assert.equal(await get(caller, host + ':8081/', true), '404')
  assert.equal(await get(caller, '1.1.1.1/', true), '403')
  assert.deepEqual(await discover(outsider), [])
  assert.equal(await get(outsider, host + ':8080/', true), '404')
  await demo.api('/sandboxes/' + server.sandboxId, { network: { allowedPorts: [] } }, 'PATCH')
  assert.deepEqual(await discover(caller), [])
  assert.equal(await get(caller, host + ':8080/', true), '404')
  console.log('PASS 同工作区私有服务发现、回环 HTTP、凭证隔离、禁止公网、跨工作区拒绝和端口撤权')
} finally {
  for (const [owner, sid] of created.reverse()) await owner.remove(sid)
  await Promise.all([demo.logout(), other.logout()])
}
