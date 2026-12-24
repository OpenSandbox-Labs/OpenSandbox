// 以 Node UID 联结加压前、运行中、暂停恢复、回收和冷却后的节点清单。
// 无需集群写权限。保留原始回执，只输出本次报告内的序号，不泄露真实节点名、UID、池或会话标识。
import assert from 'node:assert/strict'
import {readFileSync,writeFileSync} from 'node:fs'
import {execFileSync} from 'node:child_process'
import {createHash} from 'node:crypto'

function verify(){
  const [input,mode]=process.argv.slice(2)
  const joined=mode==='--joined'
  assert.ok(!mode || joined || mode==='--withdrawn')
  const pool=process.env.OPENSANDBOX_K8S_NODEPOOL
  assert.ok(input && /^[A-Za-z0-9_-]{1,63}$/.test(pool||''))
  const raw=readFileSync(input)
  const r=JSON.parse(raw)
  assert.ok(r.ok && r.errors.length===0 && r.pool[0].phase==='before' && r.summary.verified>0)
  const visits=r.rounds.flatMap(round=>round.rows).filter(row=>row.create==='accepted')
  assert.ok(visits.length===r.summary.verified && visits.every(row=>row.released))
  const now=JSON.parse(execFileSync(process.env.OPENSANDBOX_KUBECTL||'kubectl',
    ['--request-timeout=12s','get','--raw','/api/v1/nodes'],
    {stdio:['ignore','pipe','ignore'],maxBuffer:32<<20,timeout:15000})).items
  const remaining=now.map(n=>n.metadata.uid)
  assert.ok(remaining.length>0 && remaining.every(Boolean))
  const label='alibabacloud.com/nodepool-id'
  const members=now.filter(n=>n.metadata.labels[label]===pool)
  const all=[...new Set(r.pool.flatMap(p=>p.uids))]
  const initial=new Set(r.pool[0].uids)
  const alias=id=>{assert.ok(id && all.includes(id));return 'n'+(all.indexOf(id)+1)}
  const added=all.filter(id=>!initial.has(id))
  const used=new Set(visits.flatMap(v=>[v.running.nodeUID,v.restored.nodeUID]))
  const hosted=added.filter(id=>used.has(id))
  // 在整个集群内消失才认定离池，避免改标签或短时 NotReady 被误算成释放。
  const departed=hosted.filter(id=>!remaining.includes(id))
  assert.ok(all.every(id=>typeof id==='string' && id.length>=16))
  assert.ok(r.pool.every(p=>p.uids.length===p.total && new Set(p.uids).size===p.total))
  // 旧批次至少保留一个初始成员作为同池锚点，拒绝用其它集群的空列表“证明”释放。
  const digest=value=>createHash('sha256').update(value).digest('hex')
  // 首次回查用仍在同池的初始成员确认集群，留存脱敏的节点指纹。整个池缩零后靠系统节点指纹交叉验证。
  const anchor=digest(pool+':'+now.filter(n=>n.metadata.labels[label]!==pool).map(n=>n.metadata.uid).sort().join('/'))
  if(mode==='--withdrawn'){
    const prior=JSON.parse(readFileSync(input+'.joined'))
    assert.ok(prior.input===digest(raw) && prior.anchor===anchor && now.some(n=>n.metadata.labels[label]!==pool))
  }else assert.ok(members.some(n=>initial.has(n.metadata.uid)))
  assert.ok(hosted.length>0 && (joined || departed.length>0))
  const timeline=[]
  for(const [i,visit] of visits.entries())for(const phase of ['running','restored']){
    const {nodeUID:node,scheduling:e}=visit[phase]
    if(!hosted.includes(node)||!e?.provision||!e?.insufficient)continue
    const registered=r.nodeCreated[node]
    const times=[e.insufficient,e.provision,registered,e.scheduled,e.started].map(Date.parse)
    assert.ok(times.every((t,i)=>Number.isFinite(t)&&(!i||times[i-1]<=t)))
    timeline.push({session:i+1,phase,node:alias(node),...e,registered,waitMs:times.at(-1)-times[0]})
  }
  if(mode)assert.ok(timeline.some(t=>joined || departed.map(alias).includes(t.node)))
  if(joined)writeFileSync(input+'.joined',JSON.stringify({input:digest(raw),anchor}),{mode:0o600})
  const report={timeUTC:r.timeUTC,recheckedUTC:new Date().toISOString(),
    inputSHA256:createHash('sha256').update(raw).digest('hex'),
    observations:r.pool.filter(p=>p.phase!=='cooldown').map(p=>({round:p.round,phase:p.phase,atMs:p.atMs,nodes:p.uids.map(alias)})),
    placements:visits.map((v,i)=>({session:i+1,first:alias(v.running.nodeUID),restore:alias(v.restored.nodeUID),released:v.released})),
    timeline,added:added.map(alias),hosted:hosted.map(alias),removedFromCluster:departed.map(alias),
    stillInCluster:all.filter(id=>remaining.includes(id)).map(alias),poolSizeAtRecheck:members.length,
    verified:r.summary.verified,rejected429:r.summary.rejected429,ok:true}
  console.log(JSON.stringify(report,null,2))
}
try { verify() }catch{
  console.error('未能证明真实新节点加入、承载和离池。请核对原始批次、集群、专属池与冷却时间。')
  process.exitCode=1
}
