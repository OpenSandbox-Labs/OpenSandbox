// 仅在独占节点验证。采样器在宿主机查看刚创建的实例，不能从租户 API 读取其他进程。
import {execFileSync} from 'node:child_process'
import {assert,client,root,save} from '../runtime.mjs'

const [node,template,sampler]=process.argv.slice(2)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
assert.ok(template && node && sampler)
const user=await client(),admin=await client('admin')
const boxes=[]
async function create(templateID){
  const box=await user.api('/sandboxes',{templateID,timeout:240,memoryMB:256})
  boxes.push(box)
  assert.equal((await admin.ui('sandboxes/'+box.sandboxID)).node,node)
  const reply=await fetch(root+'/execute',{
    method:'POST',redirect:'error',signal:AbortSignal.timeout(30000),
    headers:{'content-type':'application/json','e2b-sandbox-id':box.sandboxID,
      'x-access-token':box.envdAccessToken,'e2b-traffic-access-token':box.trafficAccessToken},
    body:JSON.stringify({language:'python',seconds:10,code:`import mmap
file=open('/usr/bin/node','rb')
mapping=mmap.mmap(file.fileno(),16<<20,access=mmap.ACCESS_READ)
sum(mapping[::4096])`})
  })
  assert.equal(reply.status,200)
  const frames=(await reply.text()).trim().split('\n').map(s=>JSON.parse(s))
  assert.equal(frames.at(-1)?.status,'ok')
  const checksum=Number(frames.find(s=>s.type==='result')?.text)
  assert.ok(checksum>0)
  return checksum
}
try{
  assert.equal(await create(undefined),await create(template))
  assert.notEqual(boxes[0].imageDigest,boxes[1].imageDigest)
  const result=JSON.parse(execFileSync(sampler,boxes.map(b=>b.sandboxID),{encoding:'utf8',timeout:15000}))
  const {samples,sharedPages}=result
  console.log(result)
  assert.equal(sharedPages,4096)
  for(const {rss,pss,shared,anonymous} of samples){
    assert.equal(rss,16384)
    assert.equal(anonymous,0)
    assert.ok(shared>=16000 && pss<=8300)
  }
  save('distribution-sharing',result)
  console.log('PASS 两个不同模板的只读映射复用相同物理页')
}finally{
  try{await Promise.all(boxes.map(box=>user.remove(box.sandboxID)))}
  finally{await Promise.all([admin.logout(),user.logout()])}
}
