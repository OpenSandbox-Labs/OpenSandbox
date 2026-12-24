// 在一次性验收空间回拨单条日志时间，等待真实 Worker 清理，避免修改宿主时钟。
import { readFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { assert, client, request, sleep } from './runtime.mjs'
const { OPENSANDBOX_NAMESPACE: ns, OPENSANDBOX_STATE: state, OPENSANDBOX_PG_PORT: port = '15432' } = process.env
assert.match(ns, /^opensandbox_test_[a-f0-9]{12}$/)
const sql = input => execFileSync('psql', ['-XqAt', '-v', 'ON_ERROR_STOP=1', '-h','127.0.0.1','-p',port,'-U','opensandbox','opensandbox'], {
  input: 'SET search_path TO '+ns+'; '+input,
  env: {PATH:process.env.PATH, PGPASSWORD:readFileSync(state+'/pg-user','utf8').trim()}
}).toString().trim()
const owner = await client()
const sid = (await owner.api('/sandboxes',{templateID:'base',timeout:240})).sandboxID
assert.match(sid,/^rl-[a-f0-9]{20}$/)
try {
  const setting = {templateID:'base',enabled:true}
  await owner.ui('runtime-logs',setting,'PUT')
  await owner.ui('sandboxes/'+sid+'/tool',{type:'shell',code:"printf '%09000d' 0; printf keep >&2"})
  const logs = async () => (await owner.ui('runtime-logs?sandboxID='+sid)).logs
  const row = (await logs()).find(r=>r.stream==='stdout')
  assert.equal(row?.text.length,8192)
  assert.ok(row.truncated && /^0+$/.test(row.text))
  console.log('PASS 超长标准输出仅保留前 8192 字节并标记截断')
  const target = "runtime_logs WHERE sid='"+sid+"' AND stream='stdout'"
  assert.equal(sql("UPDATE runtime_logs SET ts=ts-8*86400 WHERE sid='"+sid+"' AND stream='stdout' RETURNING 1"),'1')
  assert.ok(!(await logs()).some(r=>r.stream==='stdout'))
  // 内置 other 没有邮箱，给隔离账号补齐邀请地址，再走真实邀请及接受接口。
  const email='ops-member@example.com'
  assert.equal(sql("UPDATE accounts SET login='"+email+"' WHERE id='acct-other' RETURNING 1"),'1')
  const member = await client('other')
  const invite = await owner.ui('members',{email,role:'editor'})
  await member.ui('invitations/'+invite.id,{accept:true})
  const team = (await owner.ui('me')).team
  const login = {...member.login,'x-opensandbox-team':team}
  assert.equal((await request('/console/me',login)).team,team)
  for(const args of [[],[setting,'PUT']])
    await assert.rejects(request('/console/runtime-logs',login,...args),e=>e.status===403)
  console.log('PASS 同工作区协作者读取和修改运行日志均返回 403')
  for(let i=0;i<90 && sql('SELECT count(*) FROM '+target)!=='0';i++) await sleep(1000)
  assert.equal(sql('SELECT count(*) FROM '+target),'0')
  assert.ok((await logs()).some(r=>r.stream==='stderr'&&r.text==='keep'))
  console.log('PASS Worker 清除模拟八天前的日志并保留新日志')
} finally {
  await owner.remove(sid)
}
