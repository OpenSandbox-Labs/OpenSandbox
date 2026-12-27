import {execFileSync} from 'node:child_process'
import {Sandbox} from '@e2b/code-interpreter'
import {assert, until} from './runtime.mjs'

// 只观察本次沙箱的 runsc exec，不将任何宿主进程命令行写入测试报告。
function connected(id) {
  return execFileSync('ps',['-eww','-o','args='],{encoding:'utf8',maxBuffer:16<<20})
    .split('\n').some(s=>s.includes(' exec --user=1000:1000 --cwd=/home/user '+id+' /bin/opensandbox-guest'))
}

export async function checkChannel(user) {
  assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
  const box = await Sandbox.create('base',user.opts)
  try {
    assert.ok(connected(box.sandboxId),'首次请求前应已连接 Guest')
    const first = await box.commands.run('printf x >> probe && cat probe')
    assert.equal(first.stdout,'x')
    assert.equal(connected(box.sandboxId),false)
    assert.equal((await box.commands.run('cat probe')).stdout,'x')
  } finally { await box.kill() }
  const idle = await Sandbox.create('base',user.opts)
  try {
    assert.ok(connected(idle.sandboxId))
    await until(()=>!connected(idle.sandboxId),'空闲预连接超时释放')
    assert.equal((await idle.commands.run('printf expired')).stdout,'expired')
  } finally { await idle.kill() }
  console.log('PASS Guest 首命令预连接、单次消费、空闲释放后回退')
}
