// 在独占测试集群运行。由测试环境提供只操作测试镜像源的可执行钩子，支持 down、check、up。
import {execFileSync} from 'node:child_process'
import {assert,client,until} from '../runtime.mjs'
const [node,template,hook]=process.argv.slice(2)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
assert.match(hook,/^\//)
const admin=await client('admin'),user=await client()
const ids=[]
const run=step=>execFileSync(hook,[step],{timeout:50000,stdio:'ignore'})
const report=async()=> (await admin.ui('distribution')).nodes.find(n=>n.id===node)
async function create(){
  const box=await user.api('/sandboxes',{templateID:template,timeout:450})
  ids.push(box.sandboxID)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxID)).node,node)
  return box
}
async function marker(id,n){
  // 每次选不同的块，验证从未被该会话读取的内容，不能只看挂载点。
  const code='n='+n+'; got=$(dd if=/cold.bin bs=1048576 skip=$n count=1 2>/dev/null | head -c32 | od -An -v -tx1 | tr -d " \\n"); want=$(printf "opensandbox-cold:%s" "$n"| sha256sum|cut -d" " -f1); test "$got" = "$want"'
  const r=await user.ui('sandboxes/'+id+'/tool',{type:'shell',code})
  assert.equal(r.exitCode,0)
}
let stopped=false,restore=false
try{
  const first=await create()
  const initial=await report()
  const cached=initial.stats.images.find(i=>i.image===first.imageDigest)
  assert.ok(!initial.paused && cached && cached.cachedBytes===cached.bytes && initial.stats.queue===0)
  await marker(first.sandboxID,0)
  await admin.ui('distribution/nodes/'+node,{action:'stop'})
  stopped=true
  await until(async()=>{const n=await report();return n.paused && n.effective.reasons.includes('manual')},'停用传输')
  const before=(await report()).stats
  restore=true
  run('down')
  run('check')
  await marker(first.sandboxID,9077)
  const second=await create()
  assert.equal(second.imageDigest,first.imageDigest)
  await marker(second.sandboxID,8049)
  run('check')
  const next=await until(async()=>{const n=await report();return n.updated>initial.updated+6 && n.stats},'流量核对')
  for(const k of ['originBytes','peerBytes','downloadBytes','dragonflyBytes'])assert.equal(next[k],before[k])
  console.log('PASS 镜像源和分发同时不可用，已有实例、新建实例读取独立偏移正确，分发流量增量为零')
}finally{
  try{if(restore)run('up')}finally{
    if(stopped)await admin.ui('distribution/nodes/'+node,{action:'resume'})
    for(const id of ids)await user.remove(id)
    await Promise.all([admin.logout(),user.logout()])
  }
}
