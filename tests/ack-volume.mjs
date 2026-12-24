// 仅在独立 ACK 验收空间运行。真实卷用量、容量、回传和恢复均走现有 API。
import { randomBytes } from 'node:crypto'
import { assert, client, root } from './runtime.mjs'

assert.equal(process.env.OPENSANDBOX_EXECUTOR, 'kubernetes')
assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root, 'http://127.0.0.1:' + process.env.OPENSANDBOX_PORT)
const owner = await client(), other = await client('other')
const boxes = new Set()
const fail = (job, status=409) => assert.rejects(job, err => err.status === status)
const sandbox = sid => '/sandboxes/' + sid
const shell = async (sid, code) => {
  const out = await owner.ui('sandboxes/' + sid + '/tool', {type:'shell', code})
  assert.equal(out.exitCode, 0)
  return Buffer.from(out.stdout,'base64').toString().trim()
}
let volume
const endpoint = () => 'volumes/' + volume.id
const resize = (sizeMB, expectedSizeMB) => owner.ui(endpoint(), {sizeMB, expectedSizeMB}, 'PATCH')
const inspect = async mb => {
  const row = await owner.ui(endpoint())
  assert.equal(row.actualMB, mb)
  assert.equal(row.sizeMB, mb)
  assert.ok(row.usedBytes >= 18 * 1048576)
}
async function create(readOnly=false) {
  const box = await owner.api('/sandboxes', {
    timeout:900, idleSeconds:600,
    volumeMounts:[{name:volume.id, path:'/mnt/meter', readOnly}],
  })
  boxes.add(box.sandboxID)
  return box.sandboxID
}
async function close(sid) {
  await owner.remove(sid)
  boxes.delete(sid)
}
try {
  volume = await owner.ui('volumes', {name:'resize-' + randomBytes(6).toString('hex'), sizeMB:64})
  const sid = await create(), path = sandbox(sid)
  const generation = (await owner.api(path)).generation
  const hash = await shell(sid, 'set -e; head -c 18874368 /dev/urandom > /mnt/meter/data; sha256sum /mnt/meter/data')
  assert.match(hash,/^[a-f0-9]{64}  \/mnt\/meter\/data$/)
  await inspect(64)
  await fail(other.ui(endpoint(), {sizeMB:96}, 'PATCH'), 404)
  await resize(96,64)
  await inspect(96)
  await fail(resize(80,64))
  await fail(resize(16,96))
  await inspect(96)
  await resize(48,96)
  await inspect(48)
  assert.equal((await owner.api(path)).generation, generation)
  assert.equal(await shell(sid,'sha256sum /mnt/meter/data'),hash)
  console.log('PASS 独占写卷真实扩缩容、旧值冲突、低于用量拒绝，代次和文件摘要不变')

  await owner.api(path + '/pause', {mode:'light'})
  await fail(resize(64,48))
  assert.equal((await owner.api(path)).sleepMode, 'light')
  await owner.api(path + '/connect', {timeout:900})
  await resize(64,48)
  await owner.api(path + '/pause', {})
  await owner.api(path + '/connect', {timeout:900})
  await inspect(64)
  assert.equal(await shell(sid,'sha256sum /mnt/meter/data'),hash)
  await close(sid)
  console.log('PASS 浅休眠拒绝且不唤醒，完整暂停后恢复新容量，删除回传 18 MiB')

  const first = await create(true)
  await fail(resize(96,64))
  const second = await create(true)
  await fail(resize(96,64))
  await inspect(64)
  for (const reader of [first,second]) {
    assert.equal(await shell(reader,'sha256sum /mnt/meter/data'),hash)
    await close(reader)
  }
  await resize(32,64)
  assert.equal((await owner.ui(endpoint())).sizeMB,32)
  console.log('PASS 单读者及多读者禁止在线调容，独立副本一致，全部释放后可离线调容')
} finally {
  for (const sid of boxes) await close(sid)
  if (volume) await owner.ui(endpoint(),undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
