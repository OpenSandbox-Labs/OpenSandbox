// 仅用于独占测试池。临时关闭整个池的互传和回源，验证未补齐时的读错误以及同一沙箱的恢复。
import {assert,client,until} from '../runtime.mjs'
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const [id,templateID]=process.argv.slice(2)
assert.ok(id&&templateID)
const admin=await client('admin'),user=await client()
const report=()=>admin.ui('distribution')
const node=r=>r.nodes.find(n=>n.id===id)
let box
async function marker(n){
  // 校验失败和底层 I/O 错误必须区分。即使读到了全零块，也不能当作正确的拒绝。
  const code='n='+n+'; LC_ALL=C dd if=/cold.bin bs=1048576 skip=$n count=1 of=/tmp/block 2>/tmp/errors || { grep -qi "error" /tmp/errors && exit 52; exit 53; }; got=$(head -c32 /tmp/block|od -An -v -tx1|tr -d " \\n"); want=$(printf "opensandbox-cold:%s" "$n"|sha256sum|cut -d" " -f1); test "$got" = "$want"'
  return (await user.ui('sandboxes/'+box.sandboxID+'/tool',{type:'shell',code})).exitCode
}
try{
  const r=await report(),pool=r.pools.find(p=>p.id===node(r).pool)
  assert.ok(node(r).effective.p2p&&node(r).effective.originFallback)
  box=await user.api('/sandboxes',{templateID,timeout:260})
  assert.equal((await admin.ui('sandboxes/'+box.sandboxID)).node,id)
  const set=policy=>admin.ui('distribution/pools/'+pool.id,policy,'PUT')
  assert.equal(await marker(0),0)
  try{
    await set({...pool.policy,p2p:false,originFallback:false})
    await until(async()=>{const n=node(await report());return !n.effective.p2p&&!n.effective.originFallback},'关闭回源和互传')
    const entry=node(await report()).stats.images.find(i=>i.image===box.imageDigest)
    assert.ok(entry.cachedBytes>0&&entry.cachedBytes<entry.bytes/2)
    assert.equal(await marker(0),0)
    const start=Date.now()
    assert.equal(await marker(9899),52)
    const ms=Date.now()-start
    assert.ok(ms<30000)
    console.log(JSON.stringify({ms,cached:entry.cachedBytes,full:entry.bytes}))
  }finally{
    await set(pool.policy)
    await until(async()=>{const n=node(await report());return n.effective.p2p&&n.effective.originFallback},'恢复分发')
  }
  assert.equal(await marker(9899),0)
  console.log('PASS 服务来源停用后已读块可用，缺失块返回读错误，恢复后原沙箱读到正确内容')
}finally{
  if(box)await user.remove(box.sandboxID)
  await Promise.all([admin.logout(),user.logout()])
}
