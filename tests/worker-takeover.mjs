import { Sandbox } from '@e2b/code-interpreter'
import { readFileSync, writeFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { randomBytes } from 'node:crypto'
import { assert, client, workPath } from './runtime.mjs'

const [phase, dir] = process.argv.slice(2)
const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
const user = await client()
const opts = {...user.opts, requestTimeoutMs:120000, timeoutMs:600000}
const record = join(dir,'session.json')
const path = '/home/user/takeover.txt'
const js = async (box,code) => (await box.runCode(code,{language:'javascript'})).text
if (phase === 'create') {
  const marker = randomBytes(12).toString('hex')
  const box = await Sandbox.create(opts)
  await box.files.write(path, marker)
  assert.equal(await js(box,'let retained=41; retained'),'41')
  assert.equal(await box.pause(),true)
  assert.ok(!existsSync(workPath(box.sandboxId)))
  writeFileSync(record,JSON.stringify({sid:box.sandboxId,marker}))
} else {
  const {sid,marker} = JSON.parse(readFileSync(record))
  const second = join(dir,'.state','runs',env.OPENSANDBOX_NAMESPACE,'worker','node-b',sid)
  const work = workPath(sid,'node-b',join(dir,'.state/xfs'))
  if (phase === 'denied') {
    await assert.rejects(user.api('/sandboxes/'+sid+'/connect',{timeout:600}),e=>[409,503].includes(e.status))
    assert.ok(!existsSync(second) && !existsSync(work))
    console.log('PASS 异域 Worker 无权接管')
  } else if (phase === 'restore') {
    assert.ok(!existsSync(second) && !existsSync(work))
    const box = await Sandbox.connect(sid,opts)
    assert.ok(existsSync(second))
    // 同机启动的接管进程也必须从独立的空目录获得签名视图，不能复用源机挂载。
    const base = readFileSync(join(dir,'.cache/image'),'utf8').trim()
    assert.match(base,/^[a-f0-9]{64}$/)
    assert.ok(existsSync(join(dir,'.state/distribution/scoped/public/roots',base,'bin/opensandbox-guest')))
    assert.ok(!existsSync(join(dir,'.cache/images',base)) && !existsSync(join(dir,'.cache/oci',base)))
    assert.equal(await box.files.read(path),marker)
    assert.equal(readFileSync(join(work,'takeover.txt'),'utf8'),marker)
    assert.equal(await js(box,'++retained'),'42')
    await box.files.write(path,marker+'-next')
    assert.equal(await box.pause(),true)
    assert.ok(!existsSync(work))
    console.log('PASS 空盘 Worker 从 S3 恢复原会话工作盘和 JS 内存')
  } else {
    assert.equal(phase,'return')
    const box = await Sandbox.connect(sid,opts)
    assert.equal(await box.files.read(path),marker+'-next')
    assert.equal(await js(box,'++retained'),'43')
    await box.kill()
    console.log('PASS 回迁至原 Worker 后工作盘与内存均为最新代次')
  }
}
