// 固定向量在 Rust 内存测试中完成。这里只发起必被代理拒绝的请求，不向云服务发送签名。
import { randomUUID } from 'node:crypto'
import { Sandbox } from 'e2b'
import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const {opts, api, ui, logout} = await client()
const key = 'fc.sandbox.network.resign-credentials'
const replace = 'fc.sandbox.network.header-value-replacements'
const fake = {
  accessKeyId: 'fixture-' + randomUUID(),
  accessKeySecret: 'fixture-' + randomUUID(),
  securityToken: 'fixture-' + randomUUID()
}
function entry(placeholder, domains) {
  return {placeholder, value: JSON.stringify({...fake, domains})}
}
function rules(...entries) {
  return {[key]: [{transform: {headers: {[replace]: JSON.stringify(entries)}}}]}
}
const hidden = value => {
  const text = JSON.stringify(value)
  assert.ok(Object.values(fake).every(s => !text.includes(s)), '凭据不应出现在响应或事件中')
}
const first = entry('alias-a', ['*.example.com','!blocked.example.com'])
const second = entry('alias-b', [])
const box = await Sandbox.create('base', {
  ...opts, timeoutMs: 240000, allowInternetAccess:false,
  network: {allowOut:['example.com'], denyOut:['0.0.0.0/0'], rules:rules(first,second)}
})
try {
  const info = () => api('/sandboxes/' + box.sandboxId)
  hidden(await info())
  hidden((await box.commands.run('env')).stdout)
  for (const bad of [
    rules(first,first), rules(entry('alias-a',['*'])), rules(entry('alias-a',['!*.example.com'])),
    rules(entry('alias-a',['127.0.0.1'])), rules(entry('alias-a',['example.com:443'])),
    rules({placeholder:'alias-a',value:JSON.stringify({accessKeySecret:fake.accessKeySecret})}),
    rules({placeholder:'alias-a',value:'{'})
  ]) {
    await assert.rejects(box.updateNetwork({rules:bad}), error => {
      hidden(error.message)
      return error.statusCode === 400
    })
  }
  // example.com 仅用于公网 DNS 解析。通配子域不含根域，禁用组也不能借其他组授权。
  const rejected = async (scheme, alias) => {
    const cmd = 'curl -q -sS --http1.1 --max-time 20 -o /dev/null -w "%{http_code}" ' +
      "-H 'Authorization: acs " + alias + ":AAAAAAAAAAAAAAAAAAAAAAAAAAA=' " +
      "-H 'x-acs-security-token: placeholder' " + scheme + '://example.com/'
    const {stdout} = await box.commands.run(cmd,{timeoutMs:30000})
    assert.equal(stdout.trim(),'403')
  }
  await rejected('https','alias-a')
  await rejected('https','alias-b')
  await box.updateNetwork({rules:rules(entry('alias-a',['example.com']),second)})
  await rejected('http','alias-a')
  await rejected('https','alias-b')
  // 不带日期、签名版本等公共字段，即使精确命中也必须拒绝。
  await rejected('https','alias-a')
  hidden(await info())
  const events = await ui('events?q='+box.sandboxId+'&action=outbound_refused')
  assert.ok(events.some(e=>e.action==='outbound_refused' && e.state.includes('example.com')))
  hidden(events)
  console.log('PASS 自带凭证配置、轮换、域名隔离、明文及缺字段拒绝、凭据不回显')
} finally {
  await box.kill()
  await logout()
}
