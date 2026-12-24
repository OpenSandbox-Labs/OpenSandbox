// 两个真实 API 进程、同一数据库与 Worker。请求断开后只能按幂等键认领第一次的结果。
import { Sandbox } from '@e2b/code-interpreter'
import { readFileSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { assert,client,root,until,save } from './runtime.mjs'
const ns=process.env.OPENSANDBOX_NAMESPACE
assert.match(ns,/^opensandbox_test_[a-f0-9]+$/)
const port=Number(process.env.OPENSANDBOX_SECOND_PORT)
assert.ok(port>1024 && port<=65535)
const side='http://127.0.0.1:'+port
const expected=readFileSync(process.env.OPENSANDBOX_STATE+'/runs/'+ns+'/api-'+port+'.instance','utf8').trim()
assert.equal((await (await fetch(side+'/readyz',{redirect:'error'})).json()).instance,expected)
const u=await client(), other=await client('other')
const seen=new Set(), proofs=[]
function pass(label){proofs.push(label);console.log('PASS '+label)}
const before=await u.quota()
const call=async(who,url,path,method='GET',data,key,prefer=false,status=200,signal)=>{
  const headers={'content-type':'application/json','x-api-key':who.opts.apiKey}
  if(key)headers['idempotency-key']=key
  if(prefer)headers.prefer='respond-async'
  const r=await fetch(url+path,{headers,method,body:JSON.stringify(data),signal:signal||AbortSignal.timeout(20000),redirect:'error'})
  const raw=await r.text()
  assert.equal(r.status,status,method+' '+path.split('?')[0]+' HTTP '+r.status)
  assert.ok(r.headers.get('x-request-id'))
  const body=raw?JSON.parse(raw):null
  if(body?.sandboxID&&who===u)seen.add(body.sandboxID)
  return {body,headers:r.headers}
}
const version='/v2/sandboxes'
const stop=async id=>{await u.remove(id);seen.delete(id)}
const patch=(id,b,status=200)=>call(u,root,version+'/'+id,'PATCH',b,null,false,status)
const pending=(id,status)=>until(async()=>{
  const v=await u.api('/operations/'+id)
  assert.equal(v.envdAccessToken,undefined)
  return v.status===status?v:null
},status)
let tpl
try{
  const caps=await u.api('/v2/capabilities')
  assert.equal(caps.sandbox.create.cancel,'pending')
  await call(u,root,version,'POST',{},null,true,400)
  const req={templateID:'base',metadata:{job:'research',task:'task-1'},timeout:180}
  const key=randomUUID()
  const [{body:a},{body:b}]=await Promise.all([
    call(u,root,version,'POST',req,key,false,201),
    call(u,side,'/sandboxes','POST',{timeout:180,metadata:{task:'task-1',job:'research'},templateID:'base'},key,false,201)
  ])
  assert.ok(a.sandboxID&&a.sandboxID===b.sandboxID)
  const sid=a.sandboxID
  const q=await u.quota()
  assert.equal(q.sessions,before.sessions+1)
  assert.equal(q.active,before.active+1)
  const events=(await u.ui('events')).filter(e=>e.sid===sid)
  for(const action of ['scheduled','create'])assert.equal(events.filter(e=>e.action===action).length,1)
  await call(u,side,version,'POST',{...req,timeout:90},key,false,409)
  const {body:x}=await call(other,side,version,'POST',req,key,false,201)
  assert.notEqual(x.sandboxID,sid)
  await other.remove(x.sandboxID)
  await call(other,side,'/operations/op-'+sid,'GET',undefined,null,false,404)
  await call(u,side,'/operations/op-'+sid,'DELETE',undefined,null,false,409)
  pass('双副本同键创建仅一次，内容冲突返回 409，工作区间互不影响，就绪后不可误取消')
  const {body:updated}=await patch(sid,{expectedRevision:a.revision,metadata:{job:'verify',round:'1'}})
  assert.equal(updated.metadata.job,'verify')
  assert.equal(updated.metadata.task,undefined)
  await patch(sid,{expectedRevision:a.revision,metadata:{job:'oops'}},409)
  await patch(sid,{metadata:{job:'x'.repeat(513)}},400)
  assert.equal((await u.api('/sandboxes/'+sid)).metadata.job,'verify')
  pass('元数据按版本替换，过期与超长更新不改变结果')
  await u.api('/sandboxes/'+sid+'/pause',{})
  const query=version+'?limit=1&metadata=job%3Dverify'
  const cfg={metadata:{job:'verify'}}
  const {body:c}=await call(u,side,version,'POST',cfg,randomUUID(),false,201)
  const page=await call(u,root,query)
  assert.equal(page.body[0].sandboxID,c.sandboxID)
  const token=page.headers.get('x-next-token')
  assert.match(token,/^p1-/)
  const {body:d}=await call(u,root,version,'POST',cfg,randomUUID(),false,201)
  const after=await call(u,side,query+'&nextToken='+token)
  assert.deepEqual(after.body.map(item=>item.sandboxID),[sid])
  assert.equal(after.headers.get('x-next-token'),null)
  for(const [who,p] of [[u,query.replace('verify','research')],[other,query],[u,query+'&template=node']]){
    await call(who,side,p+'&nextToken='+token,'GET',undefined,null,false,400)
  }
  await call(u,root,query+'&nextToken='+token.slice(0,-2)+'xx','GET',undefined,null,false,400)
  const pager=Sandbox.list({...u.opts,query:{metadata:{job:'verify'}},limit:1})
  const listed=[]
  while(pager.hasNext && listed.length<6)listed.push(...(await pager.nextItems()).map(i=>i.sandboxId))
  assert.deepEqual(listed,[d.sandboxID,c.sandboxID,sid])
  pass('翻页中新增实例无遗漏重复，拒绝篡改和换租户游标，官方 E2B SDK 逐页读取一致')
  for(const id of [c.sandboxID,d.sandboxID,sid])await stop(id)
  tpl=await u.ui('templates',{name:'slow-creation',base:'base',startCommand:'sleep 1; echo started >> starts',readyCommand:'test -s starts'})
  assert.equal(tpl.status,'ready')
  const slow={templateID:tpl.id,timeout:80}
  // 保证提交 202 后业务仍在执行时，另一请求不能绕过创建并发。
  await u.ui('teams/demo/quota',{limits:{createConcurrency:1}},'PATCH')
  const name=randomUUID()
  const reserved=await call(u,root,version,'POST',slow,name,true,202)
  const rejected=await call(u,side,version,'POST',slow,randomUUID(),true,429)
  assert.equal(rejected.body.metric,'createConcurrency')
  await pending(reserved.body.operationID,'succeeded')
  await stop(reserved.body.sandboxID)
  await u.ui('teams/demo/quota',{limits:{createConcurrency:null}},'PATCH')
  pass('异步 202 之后、启动就绪之前，另一副本不能突破工作区创建并发')
  const first=randomUUID()
  const r=await call(u,root,version,'POST',slow,first,true,202)
  assert.equal(r.body.status,'pending')
  assert.equal(r.headers.get('retry-after'),'1')
  const loc=r.headers.get('location')
  assert.equal(loc,'/operations/'+r.body.operationID)
  const again=await call(u,side,version,'POST',slow,first,true,200)
  assert.equal(again.body.sandboxID,r.body.sandboxID)
  await call(other,side,loc,'DELETE',undefined,null,false,404)
  await call(u,side,loc,'DELETE',undefined,null,false,202)
  await pending(r.body.operationID,'cancelled')
  await call(u,root,loc,'DELETE')
  assert.equal((await u.quota()).active,before.active)
  await call(u,root,version+'/'+r.body.sandboxID,'GET',undefined,null,false,404)
  pass('异步操作回执可重查、可取消，持久化终态并归还配额')
  const last=randomUUID()
  const control=new AbortController()
  const orphan=call(u,root,version,'POST',slow,last,false,201,control.signal).then(()=>false,err=>err.name==='AbortError')
  const allocated=await until(async()=>(await u.ui('sandboxes')).find(v=>v.templateID===tpl.id && v.state==='starting'),'首次创建已落库')
  control.abort()
  assert.equal(await orphan,true)
  const {body:retry}=await call(u,side,version,'POST',slow,last,false,201)
  assert.equal(allocated.sandboxID,retry.sandboxID)
  const result=await pending('op-'+retry.sandboxID,'succeeded')
  const box=await Sandbox.connect(result.sandboxID,u.opts)
  assert.equal(await box.files.read('/home/user/starts'),'started\n')
  await stop(retry.sandboxID)
  pass('同步调用在调度提交后主动断开，另一副本沿用原实例，初始化只执行一次')
  save('creation',{checks:proofs,apiReplicas:2,concurrentDuplicateStarts:0,abortedRequestReplays:0})
}finally{
  for(const id of seen)await u.remove(id)
  if(tpl)await u.ui('templates/'+tpl.id,undefined,'DELETE')
  await Promise.all([u.logout(),other.logout()])
}
