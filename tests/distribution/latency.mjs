// 专用环境中以同一实例做成对测量，按 ABBA 顺序交替，保留全部成功样本。
import { createHash } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { assert, client, until, save } from '../runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
const [node,template]=process.argv.slice(2)
assert.match(node,/^[-a-zA-Z0-9]+$/)
assert.ok(template)
const user=await client(),admin=await client('admin')
const report=async()=> (await admin.ui('distribution')).nodes.find(n=>n.id===node)
const expected=createHash('sha256').update(Buffer.alloc(8<<20)).digest('hex')
const active=[],idle=[],windows=[]
let id,paused=false
async function set(run) {
  const action=run?'resume':'stop'
  const res=await admin.ui('distribution/nodes/'+node,{action})
  if(!run)paused=true
  const result=await until(async()=>{
    const r=await admin.ui('distribution')
    const n=r.nodes.find(n=>n.id===node)
    if(r.commands.find(c=>c.id===res.id)?.status!=='succeeded')return
    if(n.effective.paused===run)return
    return n
  },action,30)
  paused=!run
  assert.equal(result.stats.queue,1)
  return result.stats
}
async function request() {
  // 固定计算 8 MiB 摘要，计时包含入口、调度、命令和返回，不插入 sleep。
  const start=performance.now()
  const r=await user.ui('sandboxes/'+id+'/tool',{type:'shell',code:'head -c 8388608 /dev/zero | sha256sum'})
  assert.equal(r.exitCode,0)
  assert.equal(Buffer.from(r.stdout,'base64').toString().split(' ')[0],expected)
  return Math.round(100*(performance.now()-start))/100
}
function percentiles(samples){
  const sorted=samples.toSorted((a,b)=>a-b)
  return Object.fromEntries([50,95,99].map(p=>['p'+p,sorted[Math.ceil(sorted.length*p/100)-1]]))
}
try {
  const initial=await report()
  assert.ok(!initial.paused && initial.stats.queue===1 && initial.mode==='ready')
  const box=await user.api('/sandboxes',{templateID:template,timeout:600,cpuCount:1,memoryMB:256})
  id=box.sandboxID
  assert.equal((await admin.ui('sandboxes/'+id)).node,node)
  for(let i=0;i<8;i++)await request()
  for(const run of [false,true,true,false,true,false,false,true]){
    const before=await set(run)
    const target=run?active:idle
    for(let i=0;i<100;i++)target.push(await request())
    const after=(await report()).stats
    const delta=after.downloadBytes-before.downloadBytes
    windows.push({run,delta})
    console.log(JSON.stringify({run,delta,n:100,...percentiles(target.slice(-100))}))
    assert.equal(after.queue,1)
    if(run)assert.ok(delta>0,'未观察到后台下载')
    else assert.ok(delta<=4<<20,'暂停后仍有大量下载')
  }
  const baseline=percentiles(idle),loaded=percentiles(active)
  const change=100*(loaded.p99/baseline.p99-1)
  save('distribution-latency',{idle,active,windows,baseline,loaded,change})
  console.log(JSON.stringify({baseline,loaded,change}))
  assert.ok(change<5,'P99 影响超过目标')
}finally{
  try{if(paused)await admin.ui('distribution/nodes/'+node,{action:'resume'})}
  finally{if(id)await user.remove(id);await Promise.all([user.logout(),admin.logout()])}
}
