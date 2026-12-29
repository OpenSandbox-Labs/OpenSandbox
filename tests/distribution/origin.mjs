// 限独占验收集群。清空指定节点的目标模板，依次测量只用 S3 和复用已落盘对端的情况。
import {assert,client,save,until} from '../runtime.mjs'
import {setTimeout as delay} from 'node:timers/promises'

const [node,image]=process.argv.slice(2)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
assert.match(image,/^[a-f0-9]{64}$/)
const admin=await client('admin')
const read=()=>admin.ui('distribution')
const worker=r=>r.nodes.find(n=>n.id===node)
const target=n=>n.stats.images.find(i=>i.image===image)
const peers=s=>Object.entries(s.peerStats).filter(([k])=>k!=='dragonfly')
const action=async action=>{
  const {id}=await admin.ui('distribution/nodes/'+node,{action,scope:'public',image})
  await until(async()=>{
    const cmd=(await read()).commands.find(c=>c.id===id)
    assert.notEqual(cmd?.status,'failed')
    return cmd?.status==='succeeded'
  },action,90)
}
let policy,put
async function measure(p2p){
  const before=await read()
  const other=before.nodes.filter(n=>n.id!==node && n.pool===worker(before).pool && target(n)?.cachedBytes===target(n)?.bytes && target(n))
  assert.ok(other.length>=2,'需要至少两个已完整缓存相同镜像的对端')
  await put({...policy,p2p,uploads:p2p})
  await until(async()=>worker(await read()).effective.p2p===p2p,'策略生效')
  await action('clean')
  await until(async()=>!target(worker(await read())),'清除目标缓存')
  const base=worker(await read()).stats
  assert.equal(base.queue,0)
  const t=Date.now()
  await action('preheat')
  const end=await until(async()=>{
    await delay(1600)
    const n=worker(await read()), info=target(n)
    if(info && info.cachedBytes===info.bytes && n.stats.queue===0)return n.stats
  },'完整落盘',1100)
  const result={p2p,ms:Date.now()-t}
  for(const k of ['originBytes','peerBytes','dragonflyBytes','downloadBytes','invalidBlocks','verityBytes']){
    result[k]=end[k]-base[k]
    assert.ok(result[k]>=0)
  }
  result.sources=peers(end).map(([k,v])=>v.bytes-(base.peerStats[k]?.bytes||0)).filter(n=>n>0).sort((a,b)=>a-b)
  assert.equal(result.invalidBlocks,0)
  console.log(result)
  return result
}
try{
  const d=await read(),pool=d.pools.find(p=>p.id===worker(d).pool)
  policy=pool.policy
  assert.ok(policy.p2p && policy.uploads && policy.originFallback)
  put=body=>admin.ui('distribution/pools/'+pool.id,body,'PUT')
  const baseline=await measure(false),linked=await measure(true)
  const reduction=100*(1-(linked.originBytes+linked.verityBytes)/(baseline.originBytes+baseline.verityBytes))
  save('distribution-origin',{baseline,linked,reduction})
  assert.equal(baseline.peerBytes+baseline.dragonflyBytes,0)
  assert.ok(baseline.originBytes>=10*2**30 && linked.peerBytes>=10*2**30)
  assert.equal(linked.dragonflyBytes,0,'混合来源要额外测量种子回源，不能计入本组')
  assert.ok(linked.sources.length>=2)
  assert.ok(reduction>90)
  console.log('PASS 两个热节点共同供数，内容与大校验树回源减少',reduction.toFixed(2)+'%')
}finally{
  try{if(put)await put(policy)}finally{await admin.logout()}
}
