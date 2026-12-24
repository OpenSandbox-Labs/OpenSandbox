// 使用独立测试工作区，验证官方 ROA 路径与 OpenSandbox 的构建、实例创建和权限边界。
import { randomBytes } from 'node:crypto'
import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const [owner, other] = await Promise.all([client(), client('other')])
const root = '/pop/2026-08-20/templates'
const name = 'pop-' + randomBytes(6).toString('hex')
const steps = [
  {type:'USER',args:['user']},
  {type:'WORKDIR',args:["/home/user/build dir"]},
  {type:'ENV',args:['APP_MESSAGE',"it's $(touch injected)",'APP_MODE','ok']},
  {type:'RUN',args:['test "$(id -u)" = 1000 && printf "%s" "$APP_MESSAGE" > message && cd /tmp && export APP_MODE=no','user']},
  {type:'RUN',args:[`test "$APP_MODE" = ok && test ! -e injected && grep -Fq "it's \\$(touch injected)" message && touch ../built`]}
]
const runtimeConfig = {
  cpu: 0.5, memorySize: 256, diskSize: 64,
  sandboxConfig: {image:'opensandbox:python-node', steps, startCommand:'echo first > version', readyCommand:'test -f built && grep -q first version'}
}
const input = {teamID:'demo', name, runtimeConfig}
const reject = (fn, status) => assert.rejects(fn, e => e.status === status)
let path, sid
try {
  await reject(() => other.api(root, input), 403)
  await reject(() => owner.api(root, {...input, buildConfig:{copy:{enabled:true}}}), 400)
  for (const step of [
    {type:'USER',args:['root']}, {type:'RUN',args:['true','root']}, {type:'COPY',args:['a','b']},
    {type:'ENV',args:['X']}, {type:'ENV',args:['A;echo bad','x']}, {type:'WORKDIR',args:['relative']}
  ]) await reject(() => owner.api(root, {...input, runtimeConfig:{sandboxConfig:{steps:[step]}}}), 400)
  const created = await owner.api(root, input)
  assert.ok(created.templateID)
  path = root + '/' + created.templateID + '?teamID=demo'
  assert.equal(created.code, '200')
  assert.ok(created.requestId)
  const row = await owner.api(path)
  assert.equal(row.name, name)
  assert.equal(row.status.state, 'ready')
  assert.deepEqual(row.runtimeConfig, runtimeConfig)
  assert.equal(row.teamID, 'demo')
  assert.ok(!('_env' in row))
  const page = await owner.api(root + '?teamID=demo&prefix=' + name + '&maxResults=1')
  assert.deepEqual(page.templates.map(t => t.templateID), [created.templateID])
  const end = await owner.api(root + "?teamID=demo&prefix=" + name + "&nextToken=" + created.templateID)
  assert.deepEqual(end.templates, [])
  await reject(() => owner.api(root + '?teamID=demo&maxResults=101'), 400)
  await reject(() => other.api(path), 403)
  await reject(() => other.api(path.replace('=demo', '=other')), 404)
  await reject(() => owner.api(path, {runtimeConfig:{}}, 'PUT'), 400)
  const changed = {startCommand:'echo second > version', readyCommand:'test -f built && grep -q second version'}
  const updated = await owner.api(path, {runtimeConfig:{sandboxConfig:changed}}, 'PUT')
  assert.equal(updated.templateID, created.templateID)
  const fresh = await owner.api(path)
  assert.equal(fresh.status.state, 'ready')
  assert.deepEqual(fresh.runtimeConfig, {...runtimeConfig, sandboxConfig:{...runtimeConfig.sandboxConfig,...changed}})
  const box = await owner.api('/sandboxes', {templateID:created.templateID,timeout:120})
  sid = box.sandboxID
  assert.equal(box.templateID, created.templateID)
  await owner.remove(sid)
  sid = undefined
  const replace = sandboxConfig => owner.api(path,{runtimeConfig:{sandboxConfig}},'PUT')
  await replace({steps:[{type:'RUN',args:['exit 1']},{type:'RUN',args:['touch built']}]})
  const failed = await owner.api(path)
  assert.equal(failed.status.state,'updateFailed')
  assert.deepEqual(failed.runtimeConfig.sandboxConfig.steps,steps)
  const next = [{type:'RUN',args:['touch updated']}]
  await replace({steps:next,readyCommand:'test -f updated && test ! -e built'})
  const replaced = await owner.api(path)
  assert.equal(replaced.status.state,'ready')
  assert.deepEqual(replaced.runtimeConfig.sandboxConfig.steps,next)
  await replace({steps:[],readyCommand:'test ! -e updated && test ! -e built'})
  const cleared = await owner.api(path)
  assert.equal(cleared.status.state,'ready')
  assert.deepEqual(cleared.runtimeConfig.sandboxConfig.steps,[])
  assert.equal((await owner.api(path, undefined, 'DELETE')).code, '200')
  await reject(() => owner.api(path), 404)
  path = undefined
  console.log('Sandbox 2026-08-20 template CRUD, isolation and sandbox launch passed')
} finally {
  if (sid) await owner.remove(sid)
  if (path) await owner.api(path, undefined, 'DELETE', {}, [404])
  await Promise.all([owner.logout(), other.logout()])
}
