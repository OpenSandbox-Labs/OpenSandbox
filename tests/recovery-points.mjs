// 在 worker-takeover.sh 隔离的共享制品环境执行，验证按时间恢复与代次单调性。
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client } from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
const user = await client()
const admin = await client('admin')
const viewer = await client('viewer')
const box = await Sandbox.create({...user.opts, timeoutMs:600000, requestTimeoutMs:120000})
const path = 'sandboxes/'+box.sandboxId
const inspect = () => admin.ui(path)
const action = async (action,extra={}) => admin.ui(path+'/actions',{
  action,revision:(await inspect()).revision,reason:'测试历史恢复点',...extra
})
const js = async code => (await box.runCode(code,{language:'javascript'})).text
try {
  await assert.rejects(viewer.ui(path+'/actions',{action:'checkpoint',reason:'权限测试'}),e=>e.status===403)
  const file='/home/user/recovery.txt'
  await box.files.write(file,'first')
  assert.equal(await js('let historic=11; historic'),'11')
  await action('checkpoint')
  const first=(await inspect()).checkpoints.at(-1)
  assert.ok(first.at>0 && !first.hashes)
  await box.files.write(file,'second')
  assert.equal(await js('++historic'),'12')
  await action('checkpoint')
  await box.pause()
  const before=await inspect()
  await assert.rejects(action('pitr',{at:0}),e=>e.status===409)
  const {instance}=await action('pitr',{at:first.at})
  assert.equal(instance.state,'running')
  assert.ok(instance.generation>before.generation)
  assert.equal(await box.files.read(file),'first')
  assert.equal(await js('historic'),'11')
  const source=instance.node
  const node=async()=>(await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id===source)
  const result=await admin.ui('nodes/'+source+'/drain',{
    revision:(await node()).revision,confirm:source,migrate:true,reason:'维护迁移验证'
  })
  assert.ok(result.migrated.includes(box.sandboxId))
  const moved=await inspect()
  assert.notEqual(moved.node,source)
  assert.equal(moved.state,'running')
  assert.equal(await js('++historic'),'12')
  assert.equal(await box.files.read(file),'first')
  console.log('PASS 维护迁移后内存和工作盘连续')
  console.log('PASS 恢复点权限、时间边界、工作盘和内存回滚、代次单调递增')
} finally {
  await user.remove(box.sandboxId)
  await Promise.all([admin.logout(),viewer.logout(),user.logout()])
}
