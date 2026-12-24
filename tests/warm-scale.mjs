// 只在独立验收命名空间创建规则，跨副本竞争使用同一份已读版本。
import { execFileSync } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { assert, client, request, testReplica, until } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
function podUID(sid){
  if(process.env.OPENSANDBOX_EXECUTOR!=='kubernetes')return null
  const rows=JSON.parse(execFileSync(process.env.OPENSANDBOX_KUBECTL||'kubectl',
    ['-n',process.env.OPENSANDBOX_K8S_NAMESPACE,'get','pods','-l','opensandbox.io/session='+sid,'-o','json'],{encoding:'utf8'})).items
  assert.equal(rows.length,1)
  assert.equal(rows[0].status.phase,'Running')
  return rows[0].metadata.uid
}
const twin=await testReplica()
const [owner,other,admin]=await Promise.all([client(),client('other'),client('admin')])
const baseline=await owner.quota()
const template=await owner.ui('templates',{name:'scale-'+randomBytes(6).toString('hex'),cpuCount:0.5,
  startCommand:'echo ready > version',readyCommand:'grep -q ready version'})
const path='templates/'+template.id
const warm=path+'/prewarm', scale=warm+'/scale'
const status=()=>owner.ui(warm)
const change=(s,replicas)=>({replicas,expectedRule:s.rule.id,expectedRevision:s.rule.revision??0})
const reject=(fn,status)=>assert.rejects(fn,e=>e.status===status)
let sid
async function settled(n) {
  return until(async()=>{
    const s=await status()
    return s.idle===n && s.starting===0 && (await owner.quota()).active===baseline.active+n+(sid?1:0) && s
  },'预热数量与配额收敛至 '+n,120)
}
async function verify(previous,result,n) {
  assert.equal(result.rule.id,previous.rule.id)
  assert.equal(result.rule.replicas,n)
  assert.equal(result.rule.revision,(previous.rule.revision??0)+1)
  const current=await settled(n)
  assert.deepEqual(Object.keys(result).sort(),Object.keys(current).sort())
  assert.deepEqual(current.rule,result.rule)
  return current
}
try {
  assert.equal(template.status,'ready')
  await owner.ui(warm,{minIdle:1,maxIdle:2,ttlSeconds:300})
  const initial=await settled(2)
  const events=()=>owner.ui('events?template='+template.id+'&action=prewarm_ready')
  const ready=await events()
  assert.equal(ready.length,2)
  const oldest=ready.at(-1).sid
  assert.ok(oldest && oldest!==ready[0].sid)
  const original=podUID(oldest)
  const body=change(initial,1)
  await reject(()=>other.ui(scale,body),404)
  await reject(()=>request('/console/'+scale,admin.login,body),403)
  for(const n of [-1,3]) await reject(()=>owner.ui(scale,change(initial,n)),400)
  await reject(()=>owner.ui(scale,{...body,expectedRule:'warm-stale'}),409)
  assert.deepEqual((await status()).rule,initial.rule)

  // 两端同时缩容，即使目标相同也只能消费一次版本号。
  const remote=async()=>{
    const r=await fetch(twin+'/console/'+scale,{method:'POST',redirect:'error',
      headers:{...owner.login,'content-type':'application/json'},body:JSON.stringify(body),signal:AbortSignal.timeout(120000)})
    if(!r.ok) throw Object.assign(new Error('副本扩缩容失败'),{status:r.status})
    return r.json()
  }
  const races=await Promise.allSettled([owner.ui(scale,body),remote()])
  assert.deepEqual(races.filter(r=>r.status==='rejected').map(r=>r.reason.status),[409])
  const one=await verify(initial,races.find(r=>r.status==='fulfilled').value,1)
  await reject(()=>owner.ui(scale,change(initial,0)),409)
  const same=await owner.ui(scale,change(one,1))
  assert.deepEqual(same.rule,one.rule)
  assert.equal(podUID(oldest),original)
  const hot=await owner.api('/sandboxes',{templateID:template.id,timeout:600,idleSeconds:480})
  sid=hot.sandboxID
  assert.equal(hot.startup.layer,'warm')
  assert.equal(sid,oldest,'缩容应保留最早就绪的实例')
  const tool=(type,code)=>owner.ui('sandboxes/'+sid+'/tool',{type,code})
  // 用后台进程自身的 PID 和启动时刻识别原进程，避免仅凭文件存在判定进程仍存活。
  await tool('background','echo $$ > pid; exec sleep 500')
  const processStart=async()=>{
    const r=await tool('shell',`test -e pid && cat /proc/$(cat pid)/stat`)
    const fields=Buffer.from(r.stdout,'base64').toString().trim().split(' ')
    return fields[1]==='(sleep)' && fields[21] && [fields[0],fields[21]].join(' ')
  }
  const identity=await until(processStart,'后台进程就绪')
  await settled(1)
  const zero=await verify(one,await owner.ui(scale,change(one,0)),0)
  assert.equal(await processStart(),identity)
  assert.equal(podUID(sid),original)
  if(original)console.log('PASS 缩池、领取、补充、缩零后 Pod UID 不变，后台进程启动时间不变')
  const before=(await events()).length
  await verify(zero,await owner.ui(scale,change(zero,1)),1)
  const after=await events()
  assert.equal(after.length,before+1)
  assert.notEqual(after[0].sid,sid)
  assert.equal(await processStart(),identity)
} finally {
  try {
    if(sid) await owner.remove(sid)
    await owner.ui(path,undefined,'DELETE')
    await until(async()=> (await owner.quota()).active===baseline.active,'释放预热配额',120)
  } finally {
    await Promise.all([owner.logout(),other.logout(),admin.logout()])
  }
}
console.log('PASS 跨副本预热扩缩容、越界与过期拒绝、租户隔离、保留最早槽位、已领取进程接续和配额回收')
