// 3 个并行子实例各自执行首命令，再分别改写内存和工作盘，最后回读所有分支和父实例。
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, save } from './runtime.mjs'
import { timedFork } from './fork-timing.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const n = Number(process.env.SAMPLES || 6)
assert(Number.isSafeInteger(n) && n > 0)
const count = 3
const samples = []
const user = await client()
const admin = await client('admin')
let parent
try {
  const grant = await user.ui('applications', {metric:'active',target:count+1,reason:'批量分支验收'})
  await admin.ui('applications/'+grant.id,{status:'approved',review:'临时隔离工作区'})
  const template = await user.ui('templates',{name:'fork-batch',cpuCount:0.5,memoryMB:256})
  parent = await Sandbox.create(template.id,{...user.opts,timeoutMs:300000})
  const value = async (box,code) => {
    const result = await box.runCode(code)
    assert.equal(result.error,undefined)
    return result.text
  }
  assert.equal(await value(parent, 'buf = bytearray(b"x") * (32 << 20)\nlen(buf)'), '33554432')
  await parent.files.write('branch-value','base')
  for(let round=1;round<=n;round++){
    const start = performance.now()
    const { children, serverMs } = await timedFork(parent,count)
    const elapsed = () => Math.round((performance.now()-start)*100)/100
    const apiMs = elapsed()
    try {
      assert.equal(children.length,count)
      assert.ok(children.every(child=>!(child instanceof Error)))
      await Promise.all(children.map(async child=>{
        const result = await child.commands.run('cat branch-value')
        assert.equal(result.exitCode,0)
        assert.equal(result.stdout,'base')
      }))
      const resultMs = elapsed()
      assert.deepEqual(Object.keys(serverMs).sort(),['capture','finalize','restore'])
      await Promise.all(children.map(async (child,i)=>{
        assert.equal(await value(child,'assert buf[0] == 120\nbuf[0] = '+i+'\nlen(buf)'), '33554432')
        await child.files.write('branch-value',String(i))
      }))
      await Promise.all([...children,parent].map(async (box,i)=>{
        assert.equal(await value(box,'buf[0]'), i===count?'120':String(i))
        assert.equal(await box.files.read('branch-value'), i===count?'base':String(i))
      }))
      samples.push({round,apiMs,resultMs,serverMs})
    } finally {
      await Promise.all(children.filter(c=>c.sandboxId).map(c=>user.remove(c.sandboxId)))
    }
  }
  save('fork-batch',{n,count,payloadMiB:32,samples})
  console.log('PASS parallel Fork verified all first commands and private memory and disk', n, count)
} finally {
  if(parent) await user.remove(parent.sandboxId)
  await Promise.all([user.logout(),admin.logout()])
}
