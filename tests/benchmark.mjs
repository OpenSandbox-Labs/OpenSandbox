// 限定随机测试命名空间。记录原始样本和拒绝个数，不把排队失败计入成功延迟。
import { Sandbox } from '@e2b/code-interpreter'
import { randomUUID } from 'node:crypto'
import { assert, sleep, client, timed, until, save } from './runtime.mjs'
import { existsSync,readFileSync } from 'node:fs'

assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const pairs=Number(process.env.OPENSANDBOX_BENCH_PAIRS||10)
assert.ok(Number.isInteger(pairs)&&pairs>=1&&pairs<=20)
const data={timeUTC:new Date().toISOString(),unit:'ms',clients:2,pairs,iterations:[],bursts:[]}
const users=await Promise.all(['demo','other'].map(client))
const fields=['create','firstCommand','coldToOutput','warmCommand','pause','firstAfterWake','release']
const samples=[]
const accepted=async(fn)=>{
  try { return [true,await fn()] }
  catch(e){if(e.status===429)return [false,null];throw e}
}
async function contention(session,neighbor) {
  // 让一个工作区在单实例上突发调用，另一个工作区同时读写自己的文件。
  const n=24
  const over=Array.from({length:n},()=>accepted(()=>session.c.ui('sandboxes/'+session.sid+'/tool',
    {type:'shell',code:'sleep 0.35; printf batch'})))
  await sleep(80)
  const [nbor,neighborMs]=await timed(()=>neighbor.box.commands.run('cat protected.txt'))
  assert.equal(nbor.stdout,neighbor.marker)
  const requests=await Promise.all(over)
  const admitted=requests.filter(r=>r[0]).length
  assert.ok(admitted>=1&&admitted<n,'突发负载须同时出现放行和明确限流')
  assert.equal((await session.box.commands.run('cat protected.txt')).stdout,session.marker)
  data.bursts.push({sent:n,admitted,rejected429:n-admitted,neighborMs})
}
async function start(c,seq){
  const marker=randomUUID()
  const row={index:seq}
  let box
  try {
    const t=performance.now()
    ;[box,row.create]=await timed(()=>Sandbox.create('base',{...c.opts,metadata:{sample:marker},timeoutMs:180000}))
    const sid=box.sandboxId
    const [r,firstMs]=await timed(()=>box.commands.run('printf '+marker+' > protected.txt; cat protected.txt'))
    row.firstCommand=firstMs
    row.coldToOutput=Math.round(performance.now()-t)
    assert.equal(r.stdout,marker)
    const [warm,ms]=await timed(()=>box.commands.run('cat protected.txt'))
    row.warmCommand=ms
    assert.equal(warm.stdout,marker)
    const code=await box.runCode('const prior='+seq+'; prior',{language:'javascript'})
    assert.equal(code.text,String(seq))
    return {c,sid,box,row,marker}
  } catch(e) {if(box)await c.remove(box.sandboxId);throw e}
}
async function restore({c,sid,row,box,marker}){
  const [ok,ms]=await timed(()=>box.pause())
  // SDK 把暂停冲突映射成 false。保留现场状态供定位，不能重试后混入成功样本。
  if(!ok){
    const state=await c.ui('sandboxes/'+sid)
    assert.fail('暂停冲突 '+JSON.stringify({index:row.index,state:state.state,generation:state.generation,
      inflight:state.inflight,active:state.populated,idle:state.idleSeconds,age:Math.floor(Date.now()/1000-state.last)}))
  }
  row.pause=ms
  const cold=await c.ui('sandboxes/'+sid)
  assert.equal(cold.populated,false)
  assert.equal(cold.state,'paused')
  assert.ok(cold.snapshotBytes>0)
  const [code,wake]=await timed(()=>box.runCode('prior+1',{language:'javascript'}))
  row.firstAfterWake=wake
  assert.equal(code.text,String(row.index+1))
  assert.equal(await box.files.read('/home/user/protected.txt'),marker)
  const [killed,release]=await timed(()=>box.kill())
  row.release=release
  assert.equal(killed,true)
  const group='/sys/fs/cgroup/'+sid+'/cgroup.events'
  assert.ok(!existsSync(group)||!readFileSync(group,'utf8').includes('populated 1'))
  samples.push(row)
}
async function all(actions){
  const settled=await Promise.allSettled(actions)
  const err=settled.find(it=>it.status==='rejected')
  if(err)throw err.reason
}
try{
  for(let i=0;i<pairs;i++){
    const live=[]
    try {
      await all(users.map((c,k)=>start(c,2*i+k).then(v=>live.push(v))))
      if(i===0)await contention(live[0],live[1])
      await all(live.map(restore))
      live.length=0
    }finally{
      await all(live.map(s=>s.c.remove(s.sid)))
    }
  }
  assert.equal(samples.length,2*pairs)
  data.iterations=samples.sort((a,b)=>a.index-b.index)
  data.latency={}
  for (const name of fields){
    const sorted=samples.map(r=>r[name]).sort((a,b)=>a-b)
    const get=p=>sorted[Math.ceil(p*sorted.length)-1]
    data.latency[name]={p50:get(0.5),p95:get(0.95),max:get(1)}
  }
  for(const c of users)await until(async()=>{
    const u=await c.quota()
    return ['active','sessions','cpuCount','memoryMB','diskSizeMB','concurrency','snapshots'].every(k=>u[k]===0)
  },'回收会话、并发和工作盘占用')
  data.reclaimed=true
  save('benchmark',data)
  console.table(data.latency)
  console.log('PASS 双账号 '+samples.length+' 次独立创建、首条命令、内存恢复和资源归还，突发 '+JSON.stringify(data.bursts[0]))
} catch(e){
  console.error('FAIL '+(e.status||e.code||e.name)+' '+String(e.message).slice(0,170))
  process.exitCode=1
} finally {await all(users.map(c=>c.logout()))}
