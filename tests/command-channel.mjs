import {Sandbox} from '@e2b/code-interpreter'
import {execFileSync} from 'node:child_process'
import {assert} from './runtime.mjs'

export async function checkChannel(user) {
  assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
  // 首命令通过非特权 PID 1 的控制通道执行，即使成功回退至 exec 也不能视为命中。
  const probe = await user.api('/sandboxes', { templateID:'base', firstCommand:{
    cmd:'/bin/bash',args:['-c','tr "\\0" " " </proc/$PPID/cmdline']
  }})
  const id = probe.sandboxID
  try {
    assert.equal(Buffer.from(probe.firstCommand.stdout,'base64').toString(),'/bin/opensandbox-guest kernel channel-v1 ')
    const box = await Sandbox.connect(id,user.opts)
    const first = await box.commands.run('printf x >> probe && cat probe')
    assert.equal(first.stdout,'x')
    // Shell 先退出时，两个输出流仍属于同一条命令。不能丢掉后代稍后写出的内容。
    const late = await box.commands.run('printf start; (sleep 0.2; printf end; printf err >&2) &')
    assert.equal(late.stdout,'startend')
    assert.equal(late.stderr,'err')
    // 让输出超过管道容量和首块上限，确认切换至日志游标后没有缺字或重复。
    const long = await box.commands.run("head -c 196608 /dev/zero | tr '\\0' a; printf done >&2")
    assert.equal(long.stdout,'a'.repeat(196608))
    assert.equal(long.stderr,'done')
    const values = ['one','two','three']
    const replies = await Promise.all(values.map(text=>box.commands.run('printf '+text)))
    assert.deepEqual(replies.map(r=>r.stdout),values)
    // 超出管道单帧限制，走原始 memfd。后续小请求仍应能正确分帧。
    assert.equal((await box.commands.run('cat probe #'+'z'.repeat(5000))).stdout,'x')
    assert.equal((await box.commands.run('cat probe')).stdout,'x')
    await user.api('/sandboxes/'+id+'/pause',{mode:'light'})
    const awake = await Sandbox.connect(id,user.opts)
    assert.equal((await awake.commands.run('cat probe')).stdout,'x')
    assert.equal(await awake.pause(),true)
    const resumed = await Sandbox.connect(id,user.opts)
    assert.equal((await resumed.commands.run('cat probe')).stdout,'x')
    // Worker 重启时匿名管道随旧进程关闭。存量实例和它后续生成的快照仍须可用。
    for(const action of ['worker-down','worker-up']) {
      execFileSync('target/debug/opensandbox',[action],{timeout:60000,stdio:'inherit'})
    }
    const adopted = await Sandbox.connect(id,user.opts)
    assert.equal((await adopted.commands.run('printf y >> probe && cat probe')).stdout,'xy')
    assert.equal(await adopted.pause(),true)
    const afterRestart = await Sandbox.connect(id,user.opts)
    assert.equal((await afterRestart.commands.run('cat probe')).stdout,'xy')
  } finally { await user.remove(id) }
  console.log('PASS 客体连续帧、并发请求、超大命令回退、浅停、完整恢复和 Worker 重启接管')
}
