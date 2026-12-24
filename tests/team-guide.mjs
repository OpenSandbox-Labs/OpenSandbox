// 使用独立测试命名空间，所有写操作限定在本次新建的团队。
import {assert, client, request} from './runtime.mjs'
import {randomUUID} from 'node:crypto'

assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
const [owner, other] = await Promise.all([client(), client('other')])
const prefix = '/pop/2026-08-20/'
const call = (path, body, method, headers=owner.login) => request(prefix+path, headers, body, method)
const denied = (p, ...statuses) => assert.rejects(p, e => statuses.includes(e.status))
const teamName = 'guide-'+randomUUID()
let teamID, keyPath, selected
try {
  await denied(owner.api(prefix+'teams'), 403)
  const created = await call('teams',{teamName,plan:'balanced'})
  teamID = created.team.teamID
  assert.ok(teamID && created.requestId && created.code==='200')
  const team = 'teams/'+teamID
  selected = {...owner.login,'x-opensandbox-team':teamID}
  const list = await call('teams?pageSize=1&teamName='+teamName)
  assert.equal(list.total,1)
  assert.equal(list.teams[0].teamID,teamID)
  assert.equal((await call(team)).team.teamName,teamName)
  const changed = await call(team,{teamName:teamName+'-2'},'PUT')
  assert.equal(changed.team.plan,'balanced')
  assert.equal(changed.team.teamName,teamName+'-2')
  await denied(call(team,undefined,'GET',other.login),404)
  await denied(call(team,undefined,'DELETE',other.login),404)
  const tag = 'quotas/tag?tagValue='+teamID
  const original = (await call(tag)).quota
  await denied(call('quotas/tag',{tagValue:teamID,cpuCores:1},'PUT',other.login),404)
  await denied(call('quotas/tag',{tagValue:teamID,cpuCores:999999},'PUT'),400)
  const quota = {tagValue:teamID,cpuCores:1,memoryGB:1,instanceCount:1}
  await call('quotas/tag',quota,'PUT')
  const current = await call(tag)
  for (const [k,v] of Object.entries(quota)) assert.equal(current.quota[k],v)
  assert.equal(current.usage.memoryGB,0)
  assert.ok((await call('quotas?maxResults=100')).quotas.some(q=>q.tagValue===teamID && q.cpuCores===1))
  await call(tag,undefined,'DELETE')
  assert.deepEqual((await call(tag)).quota,original)

  const keys = (path,body,method) => call(path,body,method,selected)
  await denied(call('api-keys',{apiKeyName:'wrong-team',teamID}),403)
  await denied(keys('api-keys',{apiKeyName:'restricted',vpcBindings:[{}]}),400)
  const issued = (await keys('api-keys',{teamID,apiKeyName:'guide',expireTime:'2099-12-31T23:59:59Z'})).apiKey
  keyPath = 'api-keys/'+issued.apiKeyID
  assert.ok(issued.apiKeyValue?.startsWith('e2b_'))
  const api = k => request('/sandboxes',{'x-api-key':k.apiKeyValue})
  await api(issued)
  await denied(call('teams',undefined,'GET',{'x-api-key':issued.apiKeyValue}),403)
  await denied(call(keyPath),404)
  await denied(call(keyPath+'/reset',{},'PUT',other.login),404)
  await denied(call(team,undefined,'DELETE'),409)
  const detail = (await keys(keyPath)).apiKey
  assert.ok(!('apiKeyValue' in detail) && detail.apiKeyMask)
  const listed = await keys('api-keys?apiKeyName=guide&status=active')
  assert.equal(listed.total,1)
  assert.ok(!('apiKeyValue' in listed.apiKeys[0]))
  await keys(keyPath,{status:'inactive'},'PUT')
  await denied(api(issued),401,403,404)
  await keys(keyPath,{status:'active'},'PUT')
  const rotated = (await keys(keyPath+'/reset',{},'PUT')).apiKey
  await denied(api(issued),401,403,404)
  await api(rotated)
  await keys(keyPath,undefined,'DELETE')
  keyPath = undefined
  await denied(api(rotated),401,403,404)
  await call(team,undefined,'DELETE')
  teamID = undefined
  await denied(call(team),404)
  console.log('Team、API Key 与配额管理接口验收通过')
} finally {
  if (keyPath) await call(keyPath,undefined,'DELETE',selected)
  if (teamID) await call('teams/'+teamID,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
