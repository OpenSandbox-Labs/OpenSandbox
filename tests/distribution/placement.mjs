// 独占的三节点池中，仅保留 B 的完整副本，避免把同分时的固定排序误认为命中缓存。
import {assert,client,until} from '../runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
const [a,b,c,image,templateID]=process.argv.slice(2)
assert.equal(new Set([a,b,c]).size,3)
assert.ok(templateID)
assert.match(image,/^[0-9a-f]{64}$/)
const admin=await client('admin'),user=await client()
const report=()=>admin.ui('distribution')
const cached=(r,node)=>r.nodes.find(n=>n.id===node).stats.images.find(m=>m.scope==='public'&&m.image===image)
const full=(r,node)=>{const m=cached(r,node);return m&&m.bytes>0&&m.bytes===m.cachedBytes}
async function command(id,action){
  const task=await admin.ui('distribution/nodes/'+id,{action,image,scope:'public'})
  return until(async()=>{
    const status=(await report()).commands.find(t=>t.id===task.id)?.status
    return ['failed','succeeded'].includes(status)&&status
  },action,90)
}
let sandbox
try{
  const pools=await admin.ui('pools')
  const pool=pools.find(p=>p.nodes.some(n=>n.id===b))
  assert.deepEqual(pool.nodes.map(n=>n.id).sort(),[a,b,c].sort())
  for(const node of pool.nodes)assert.ok(node.online&&node.mode==='ready'&&node.limits.active>0)
  assert.ok(full(await report(),b),'B 需要完整副本')
  for(const node of [a,c]){
    if(cached(await report(),node))assert.equal(await command(node,'clean'),'succeeded')
    await until(async()=>!cached(await report(),node),'清理未使用的缓存')
  }
  for(let i=0;i<6;i++){
    const firstCommand={cmd:'/bin/sh',args:['-c','stat -c %s /cold.bin']}
    const box=await user.api('/sandboxes',{templateID,timeout:360,firstCommand},'POST')
    sandbox=box.sandboxID
    assert.equal(box.imageDigest,image)
    assert.equal(box.firstCommand.exitCode,0)
    assert.equal(Buffer.from(box.firstCommand.stdout,'base64').toString().trim(),'10737418240')
    assert.equal((await admin.ui('sandboxes/'+sandbox)).node,b)
    if(!i){
      assert.equal(await command(b,'clean'),'failed')
      const r=await user.ui('sandboxes/'+sandbox+'/tool',{type:'shell',code:'test "$(stat -c %s /cold.bin)" = 10737418240'})
      assert.equal(r.exitCode,0)
      console.log('PASS 在用镜像拒绝清理，原实例继续读取')
    }
    await user.remove(sandbox)
    sandbox=null
  }
  const final=await report()
  assert.ok(!cached(final,a)&&!cached(final,c)&&full(final,b))
  console.log('PASS 三节点均可调度，6 次新建均命中唯一完整副本')
}finally{
  if(sandbox)await user.remove(sandbox)
  await Promise.all([admin.logout(),user.logout()])
}
