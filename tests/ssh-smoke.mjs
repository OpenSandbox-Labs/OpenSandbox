// 仅在明确指定的新建、暂停且空闲的 SSH 验证池使用。临时准入演示账号，最后恢复停调。
import { client, assert } from './runtime.mjs'
import { Sandbox } from '@e2b/code-interpreter'
const id=process.env.OPENSANDBOX_SSH_TEST_POOL
assert.match(id,/^pool-[a-f0-9]{20}$/)
const admin=await client('admin'),tenant=await client()
const pool=async()=>(await admin.ui('pools')).find(p=>p.id===id)
const original=await pool()
assert.ok(original.mode==='paused' && original.nodes.length===1 && original.nodes[0].online)
assert.ok(original.nodes[0].id.startsWith('ssh-') && original.allocated.active===0)
const account=(await tenant.ui('me')).account.id
const change=(mode,accounts)=>admin.ui('pools/'+id,{mode,accounts,reason:'SSH 验证池定向运行'},'PATCH')
let sid
try{
  await change('ready',[account])
  const created=await tenant.api('/sandboxes',{poolID:id,timeout:300})
  sid=created.sandboxID
  assert.ok(sid)
  assert.equal((await admin.ui('sandboxes/'+sid)).node,original.nodes[0].id)
  const box=await Sandbox.connect(sid,{...tenant.opts,requestTimeoutMs:90000})
  await box.files.write('/home/user/sample','opensandbox-ssh')
  const result=await box.commands.run('cat /home/user/sample')
  assert.equal(result.stdout,'opensandbox-ssh')
  const current=await pool()
  assert.equal(current.allocated.active,1)
  assert.ok(current.watermark>0)
  console.log('PASS 指定 SSH 资源池创建实例，官方 SDK 连接、文件、命令和分配水位')
  // 只有新节点实际加载新版解释器，中文文件才能跨暂停按默认编码读回。
  await box.files.write('/home/user/sample','节点验收')
  const read=await box.runCode("saved = open('sample').read(); print(saved)")
  assert.equal(read.logs.stdout.join('').trim(),'节点验收')
  await box.pause()
  const resumed=await Sandbox.connect(sid,{...tenant.opts,requestTimeoutMs:90000})
  assert.equal(resumed.sandboxId,sid)
  const again=await resumed.runCode("print(saved, open('sample').read()); 1/0")
  assert.equal(again.logs.stdout.join('').trim(),'节点验收 节点验收')
  assert.match(again.error.traceback,/ZeroDivisionError: division by zero$/)
  console.log('PASS 远端 Python 默认中文读写、暂停恢复变量与工作盘、异常尾行')
} finally {
  await change('paused',original.accounts)
  if(sid)await tenant.remove(sid)
  const after=await pool()
  assert.ok(after.mode==='paused' && after.allocated.active===0)
  await tenant.logout()
  await admin.logout()
}
