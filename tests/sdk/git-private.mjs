// 默认只向 GitHub 发送随机无效凭据。私库验收须显式指定受信的 HTTPS 测试源和一次性 Basic 值。
import { randomUUID } from 'node:crypto'
import { Sandbox } from 'e2b'
import { client, assert } from '../runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const { opts, api, ui } = await client()
const fixture = process.env.OPENSANDBOX_TEST_GIT_PRIVATE_URL
const basic = process.env.OPENSANDBOX_TEST_GIT_BASIC
assert.ok(Boolean(fixture) === Boolean(basic), '私库地址与一次性 Basic 凭据必须同时配置')
const url = new URL(fixture || 'https://github.com/octocat/Hello-World.git')
assert.ok(url.protocol === 'https:' && !url.port && !url.username && !url.password &&
  !url.search && !url.hash && /^\/[A-Za-z0-9_./-]+\.git$/.test(url.pathname))
const dummy = randomUUID()
const encoded = basic || Buffer.from('test:' + dummy).toString('base64')
assert.ok(/^[A-Za-z0-9+/]+=*$/.test(encoded))
const decoded = Buffer.from(encoded, 'base64').toString()
const password = decoded.slice(decoded.indexOf(':') + 1)
assert.ok(decoded.includes(':') && password.length >= 8, 'Basic 必须包含用户名和一次性口令')
const identity = 'git' + randomUUID().replaceAll('-', '').slice(0, 12)
const target = url.hostname + ':443'
const rules = { [target]: [{
  transform: { headers: { 'fc.sandbox.network.git-repository': url.pathname, Authorization: '${fc.sandbox.identity.apiKey:git}' } }
}] }
const clean = value => {
  const text = JSON.stringify(value)
  assert.ok(!text.includes(encoded) && !text.includes(password), '测试凭据泄露')
}
const key = await ui('keys', { description: 'Git 代理验收', allowSecrets: true })
let secret, box
try {
  secret = await ui('secrets', { name: identity + '--git', value: 'Basic ' + encoded })
  box = await Sandbox.create('base', {
    ...opts, apiKey: key.secret, timeoutMs: 240000, allowInternetAccess: false,
    metadata: { 'fc.sandbox.identity.name': identity },
    network: { allowOut: [target], denyOut: ['0.0.0.0/0'] }
  })
  const run = async command => {
    const result = await box.commands.run(command, { timeoutMs: 60000, envs: { GIT_TERMINAL_PROMPT: '0' } })
    clean([result.stdout, result.stderr])
    return result.stdout.trim()
  }
  const status = (path, method = 'GET') => run(
    `curl -q -sS --max-time 25 -X ${method} -o /dev/null -w '%{http_code}' '${url.origin}${path}'`)
  const refs = url.pathname + '/info/refs?service=git-upload-pack'
  const anonymous = await status(refs)
  if (fixture) assert.ok(['401', '403', '404'].includes(anonymous), '测试私库必须拒绝匿名读取')
  else assert.equal(anonymous, '200')
  await box.updateNetwork({ rules })
  assert.equal(await status('/other/repo.git/info/refs?service=git-upload-pack'), '403')
  assert.equal(await status(url.pathname + '/git-receive-pack', 'POST'), '403')
  assert.equal(await status(refs + '&extra=1'), '403')
  const authorized = await status(refs)
  if (!fixture && authorized === '401') {
    // 公开仓库可能拒绝无效的 Basic，此时先验证鉴权响应变化，再独立验证匿名 Git。
    console.log('PASS GitHub 匿名 200，注入随机无效凭据后 401')
    await box.updateNetwork({ rules: {} })
  } else assert.equal(authorized, '200')
  const repo = '/home/user/git-checkout'
  await run(`git -c protocol.version=2 clone --depth 1 '${url.href}' ${repo}`)
  assert.equal(await run(`git -C ${repo} remote get-url origin`), url.href)
  assert.match(await run(`git -C ${repo} rev-parse HEAD`), /^[a-f0-9]{40,64}$/)
  await run(`env && git -C ${repo} config --list`)
  clean(await api('/sandboxes/' + box.sandboxId))
  const events = await ui('events?q=' + box.sandboxId + '&action=outbound_allowed,outbound_refused')
  clean(events)
  assert.ok(events.filter(e => e.action === 'outbound_refused' && e.state.includes(target)).length >= 3)
  console.log('PASS Git 仓库范围、禁止推送、环境与审计无凭据')
  console.log(fixture ? 'PASS 私库拒绝匿名请求，托管凭据克隆成功' : 'PASS 公网克隆；SKIP 私库鉴权验收（未配置测试源）')
} finally {
  try { if (box) await box.kill() } finally {
    try { if (secret) await ui('secrets/' + secret.id, undefined, 'DELETE') }
    finally { await ui('keys/' + key.id, undefined, 'DELETE') }
  }
}
