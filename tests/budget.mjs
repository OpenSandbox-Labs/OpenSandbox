// 两个独立 API 共用 PG 和 Redis。仅在 accept.sh 创建的一次性命名空间执行。
import {readFileSync} from 'node:fs'
import {assert,client,root,until} from './runtime.mjs'

const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_SECOND_PORT:port}=process.env
assert.match(ns||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
assert.match(port,/^[1-5][0-9]{4}$/)
const replica='http://127.0.0.1:'+port
const ready=await (await fetch(replica+'/readyz')).json()
assert.ok(ready.instance && ready.instance===readFileSync(state+'/runs/'+ns+'/api-'+port+'.instance','utf8').trim())
const [owner,foreign,admin,viewer]=await Promise.all(['other','demo','admin','viewer'].map(client))
const initial=await owner.ui('quota')
const aid=initial.account
const a=(await owner.ui('teams',{name:'批量评测'})).id
const b=(await owner.ui('teams',{name:'在线服务'})).id
const base='/console/teams/'
const adminPath='/admin/api/accounts/'+aid
const shape={cpuCount:.5,memoryMB:256,diskSizeMB:64,idleSeconds:300}
const created=new Map()
async function call(who,team,path,body,method=body===undefined?'GET':'POST',server=root,expect=[200,201,204]){
  const res=await fetch(server+path,{method,headers:{...who.login,...(team&&{'x-opensandbox-team':team}),'content-type':'application/json'},
    redirect:'error',signal:AbortSignal.timeout(30000),body:JSON.stringify(body)})
  const value=res.status===204?null:await res.json()
  assert.ok(expect.includes(res.status),method+' '+path+' HTTP '+res.status+' '+(value?.reason||''))
  if (path==='/sandboxes'&&method==='POST'&&res.ok) created.set(value.sandboxID,[who,team])
  return {status:res.status,value}
}
async function launch(team,server=root,expect=[201]){
  return call(owner,team,'/sandboxes',shape,'POST',server,expect)
}
async function change(team,limits,expected){
  return (await call(owner,a,base+team+'/quota',{limits,expected},'PATCH',replica)).value
}
async function usage(team=a){
  return (await call(owner,a,base+team+'/quota')).value
}
async function remove(sid){
  const [who,team]=created.get(sid)
  await call(who,team,'/sandboxes/'+sid,undefined,'DELETE',replica,[204,404])
  created.delete(sid)
}
function limited(response,metric,reason='team_quota'){
  assert.equal(response.status,429)
  assert.equal(response.value.reason,reason)
  assert.equal(response.value.metric,metric)
  assert.match(response.value.message,/请/)
}
async function refuse(team,path,body,metric,method='POST'){
  limited(await call(owner,team,path,body,method,replica,[429]),metric)
}
try {
  const max=initial.limits.active
  assert.equal(max,2)
  assert.deepEqual((await usage()).overrides,{})
  assert.equal((await usage()).limits.cpuCount,initial.limits.cpuCount)
  for(const limits of [{active:max+1},{cpuCount:.3},{memoryMB:'16'},{sessions:-1},{unknown:1},{active:1,reservedActive:2}]) {
    await call(owner,a,base+a+'/quota',{limits},'PATCH',root,[400])
  }
  const limitedBody={limits:{active:1},reason:'工作区隔离验收'}
  await call(foreign,null,base+a+'/quota',limitedBody,'PATCH',root,[404])
  await call(foreign,null,base+a+'/quota',undefined,'GET',replica,[404])
  await call(viewer,null,adminPath+'/teams/'+a+'/quota',limitedBody,'PATCH',replica,[403])
  assert.ok(!(await foreign.ui('quota')).teams.some(t=>t.id===a))
  assert.deepEqual((await usage()).overrides,{})
  await change(b,{reservedActive:1})
  await call(owner,a,base+a+'/quota',{limits:{reservedActive:2}},'PATCH',root,[400])
  await change(a,{active:1,cpuCount:.5,memoryMB:256,diskSizeMB:128,sessions:2,coresPerMinute:.5})
  await call(owner,a,base+a+'/quota',{limits:{active:2},expected:{active:null}},'PATCH',root,[409])
  // 同一账号锁串行执行并发准入。一个成功时另一个不能抢走在线工作区预留名额。
  const pair=await Promise.all([root,replica].map(s=>launch(a,s,[201,429])))
  assert.deepEqual(pair.map(x=>x.status).sort(),[201,429])
  limited(pair.find(x=>x.status===429),'reservedActive')
  const sid=pair.find(x=>x.status===201).value.sandboxID
  const box='/sandboxes/'+sid
  const online=(await launch(b,replica)).value.sandboxID
  limited(await launch(b,root,[429]),'active','quota')
  const other=(await call(foreign,null,'/sandboxes',shape)).value.sandboxID
  await remove(other)
  const q=await owner.ui('quota')
  assert.equal(q.usage.active,2)
  assert.equal(q.teams.find(t=>t.id===a).usage.active,1)
  assert.equal(q.teams.find(t=>t.id===b).usage.reservedActive,1)
  console.log('PASS 双 API 同时创建只放行一次，在线预留名额可用，账号总额与异租户隔离')

  const app=await owner.ui('applications',{metric:'active',target:max+2,reason:'在线服务增加名额'})
  const approve={status:'approved',approved:max+1,review:'分阶段扩容'}
  const reviews=await Promise.all([root,replica].map(server=>call(admin,null,'/admin/api/applications/'+app.id,approve,'POST',server,[200,409])))
  assert.deepEqual(reviews.map(r=>r.status).sort(),[200,409])
  assert.equal((await usage(b)).limits.active,max+1)
  assert.equal((await usage()).limits.active,1)
  limited(await launch(a,replica,[429]),'active')
  const more=(await launch(b)).value.sandboxID
  await remove(more)
  const details=await admin.ui('accounts/'+aid+'/quota')
  assert.equal(details.teams.find(t=>t.id===b).usage.active,1)
  assert.equal(details.applications.find(r=>r.id===app.id).result,max+1)
  console.log('PASS 并发部分审批仅提交一次，继承额度立即更新，自定义分额保持不变')

  for(const patch of [{cpuCount:.75},{memoryMB:384},{diskSizeMB:160}]) {
    await refuse(a,box+'/resources',patch,Object.keys(patch)[0],'PATCH')
  }
  await change(a,{cpuCount:1})
  await refuse(a,box+'/resources',{cpuCount:.75},'coresPerMinute','PATCH')
  await change(a,{coresPerMinute:.75})
  await call(owner,a,box+'/resources',{cpuCount:.75},'PATCH')
  assert.equal((await usage()).usage.coresPerMinute,.75)
  await call(owner,a,box+'/resources',{cpuCount:.5},'PATCH')
  await call(owner,a,box+'/resources',{memoryMB:256},'PATCH')
  assert.equal((await usage()).usage.coresPerMinute,.75)
  const branches=(await call(owner,a,box+'/fork',{count:1})).value
  assert.equal(branches[0].error.reason,'team_quota')
  assert.equal(branches[0].error.metric,'active')
  await call(owner,a,box+'/pause',{})
  const paused=(await usage()).usage
  for(const [key,n] of Object.entries({active:0,cpuCount:0,memoryMB:0,sessions:1,diskSizeMB:64,concurrency:0})) assert.equal(paused[key],n,key)
  await change(a,{sessions:1,coresPerMinute:0})
  limited(await launch(a,root,[429]),'sessions')
  await refuse(a,box+'/resume',{},'coresPerMinute')
  await refuse(a,box+'/resources',{diskSizeMB:160},'diskSizeMB','PATCH')
  await change(a,{sessions:2,coresPerMinute:4})
  const temp=(await launch(a,replica)).value.sandboxID
  await refuse(a,box+'/resume',{},'active')
  await remove(temp)
  await call(owner,a,box+'/resume',{})
  assert.equal((await usage()).usage.active,1)
  console.log('PASS CPU、内存、工作盘、存活数与每分钟新增核数约束扩容、分叉和恢复，暂停归还计算资源')

  const tool='/console'+box+'/tool'
  await change(a,{createConcurrency:0,restoreConcurrency:0,watchConcurrency:0})
  await refuse(a,box+'/fork',{count:1},'createConcurrency')
  await refuse(a,box+'/connect',{},'restoreConcurrency')
  await refuse(a,box+'/commands',undefined,'watchConcurrency','GET')
  await change(a,{createConcurrency:null,restoreConcurrency:null,watchConcurrency:null,concurrency:1,commandConcurrency:1,snapshotConcurrency:0})
  await refuse(a,box+'/snapshots',{},'snapshotConcurrency')
  await Promise.all([
    call(owner,a,tool,{type:'shell',code:'sleep 3'}),
    (async()=>{
      await until(async()=>(await usage()).usage.commandConcurrency===1,'命令占用并发')
      limited(await launch(a,replica,[429]),'concurrency')
      await call(owner,b,'/sandboxes',undefined,'GET',replica)
      await change(a,{concurrency:2})
      await refuse(a,tool,{type:'shell',code:'true'},'commandConcurrency')
      assert.equal((await usage()).usage.concurrency,1)
      await call(owner,a,'/sandboxes',undefined,'GET',replica)
    })()
  ])
  assert.equal((await usage()).usage.concurrency,0)
  await change(a,{concurrency:0})
  await call(owner,a,box+'/pause',{})
  limited(await launch(a,root,[429]),'concurrency')
  await remove(sid)
  await remove(online)
  await call(admin,null,adminPath+'/teams/'+a+'/quota',{limits:{concurrency:null},reason:'恢复继承'},'PATCH')
  assert.equal((await usage()).limits.concurrency,initial.limits.concurrency)
  await call(owner,a,'/sandboxes',undefined,'GET',replica)
  const final=await owner.ui('quota')
  for(const key of ['active','cpuCount','memoryMB','diskSizeMB','sessions','concurrency']) assert.equal(final.usage[key],initial.usage[key],key)
  assert.ok((await admin.ui('audit')).some(r=>r.action==='quota.team'&&r.target===a))
  console.log('PASS 分项并发与账号、工作区原子占位，控制通道可释放，管理员恢复继承后即时生效并可审计')
} finally {
  for(const sid of created.keys()) await remove(sid)
  await Promise.all([owner,foreign,admin,viewer].map(c=>c.logout()))
}
