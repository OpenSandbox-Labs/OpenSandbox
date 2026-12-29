// 使用独占的节点池和三份有独立增量包的公共模板。回收 A 的完整包，单独验证 Dragonfly 临时分片复用。
import {execFileSync} from 'node:child_process'
import {assert,client,save,until} from '../runtime.mjs'
import {setTimeout as delay} from 'node:timers/promises'

const [a,b,first,second,third,hook]=process.argv.slice(2)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
for(const digest of [first,second,third])assert.match(digest,/^[a-f0-9]{64}$/)
assert.match(hook,/^\//)
assert.notEqual(a,b)
const stop=action=>execFileSync(hook,[action],{timeout:55000,stdio:'ignore'})
const admin=await client('admin')
const report=()=>admin.ui('distribution')
const worker=async id=>(await report()).nodes.find(n=>n.id===id)
async function command(node,action,image){
  const {id}=await admin.ui('distribution/nodes/'+node,{action,scope:'public',image})
  await until(async()=>{
    const cmd=(await report()).commands.find(c=>c.id===id)
    assert.notEqual(cmd?.status,'failed',action)
    return cmd?.status==='succeeded'
  },action,100)
}
async function download(node,image,phase){
  const target=n=>n.stats.images.find(i=>i.image===image)
  if(target(await worker(node)))await command(node,'clean',image)
  const start=(await worker(node)).stats
  assert.equal(start.queue,0)
  await command(node,'preheat',image)
  const end=await until(async()=>{
    await delay(500)
    const n=await worker(node),t=target(n)
    if(t && t.bytes===t.cachedBytes && n.stats.queue===0)return n.stats
  },phase,160)
  const row={phase}
  for(const k of ['peerBytes','originBytes','dragonflyBytes','downloadBytes','invalidBlocks'])row[k]=end[k]-start[k]
  console.log(JSON.stringify(row))
  assert.equal(row.invalidBlocks,0)
  assert.equal(row.peerBytes,0)
  assert.ok(row.downloadBytes>0)
  return row
}
let recovering=false
try{
  const p=(await worker(a)).pool
  assert.equal(p,(await worker(b)).pool)
  const policy=(await report()).pools.find(v=>v.id===p).policy
  assert.ok(policy.p2p && policy.uploads && policy.originFallback)
  assert.ok((await worker(a)).effective.uploads)
  const cold=await download(a,first,'cold')
  // 清理 A 的完整副本，等待对端发现下一轮上报。B 必须通过代理，不能走完整内容包的直连路径。
  await command(a,'clean',first)
  await until(async()=>!(await worker(a)).stats.images.some(i=>i.image===first),'移除完整包')
  await delay(5000)
  const warm=await download(b,first,'other-worker')
  recovering=true
  stop('seed-down')
  const seed=await download(b,second,'one-seed')
  stop('scheduler-down')
  const fallback=await download(b,third,'no-scheduler')
  save('distribution-proxy',{cold,warm,seed,fallback})
  assert.ok(cold.dragonflyBytes>0 && warm.dragonflyBytes>0)
  assert.ok(warm.originBytes<cold.originBytes,'跨节点未节省回源')
  assert.ok(seed.dragonflyBytes>0,'单种子未能继续提供分片')
  assert.ok(fallback.originBytes>0)
  console.log('PASS Dragonfly 跨节点分片复用、单种子故障和调度器故障回源')
}finally{
  try{if(recovering)stop('up')}finally{await admin.logout()}
}
