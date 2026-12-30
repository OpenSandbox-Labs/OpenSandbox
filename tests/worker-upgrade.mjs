// 在临时验收目录使用上一版本的本地镜像。API 保持运行，切换 Worker，验证旧 Guest 兼容路径。
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const previous = process.env.OPENSANDBOX_TEST_LEGACY_WORKER
assert.ok(previous && existsSync(previous), '指定已验证的 v1.7.0 Worker')
const image = readFileSync('.cache/image','utf8').trim()
assert.match(image, /^[a-f0-9]{64}$/)
// 旧程序使用升级前的测试目录，新程序必须通过已迁移的签名视图接管同一份 Guest。
const distribution = process.env.OPENSANDBOX_DISTRIBUTION_DIR || join(process.env.OPENSANDBOX_STATE,'distribution')
const root = join(distribution,'scoped/public/roots',image)
execFileSync('mountpoint',['-q',root])
execFileSync('cmp',['.cache/images/'+image+'/bin/opensandbox-guest',join(root,'bin/opensandbox-guest')])
assert.ok(!existsSync('.cache/images/'+image+'/.opensandbox-channel-v1') &&
  !existsSync(join(root,'.opensandbox-channel-v1')), '需要旧版 Guest')
const current = 'target/debug/opensandbox'
const run = (bin, op) => execFileSync(bin,['worker-'+op],{timeout:90000,stdio:'inherit'})
const user = await client()
let id
try {
  run(current, 'down')
  try {
    run(previous, 'up')
    const box = await Sandbox.create('base',user.opts)
    id = box.sandboxId
    assert.equal((await box.runCode('counter=41; counter')).text,'41')
    await box.files.write('old','before')
    assert.equal(await box.pause(),true)
  } finally {
    run(previous,'down')
    run(current,'up')
  }
  const resumed = await Sandbox.connect(id,user.opts)
  assert.equal((await resumed.runCode('counter+1')).text,'42')
  assert.equal((await resumed.commands.run('cat old')).stdout,'before')
  assert.equal(await resumed.pause(),true)
  const again = await Sandbox.connect(id,user.opts)
  assert.equal((await again.runCode('counter')).text,'41')
  console.log('PASS 旧版 Worker 检查点与旧 Guest 由新 Worker 接管，再次暂停恢复后内存与工作盘可用')
} finally {
  if (id) await user.remove(id)
  await user.logout()
}
