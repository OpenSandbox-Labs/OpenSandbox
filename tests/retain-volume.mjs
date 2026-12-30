// 仅在隔离 Linux 测试空间释放本脚本创建的实例和卷。
import { randomBytes } from 'node:crypto'
import { existsSync } from 'node:fs'
import { assert, client, until, workPath } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const [owner, other, admin] = await Promise.all([client(), client('other'), client('admin')])
const sessions = new Set(), volumes = new Set()
const rows = () => owner.ui('volumes')
const named = async sid => (await rows()).filter(v => v.name === 'workspace-' + sid)
const receipt = async sid => (await owner.ui('governance?sid=' + sid)).receipts[0]
const reject = (job, status) => assert.rejects(job, error => error.status === status)
const create = async body => {
  const { sandboxID } = await owner.api('/sandboxes', { timeout:240, idleSeconds:180, ...body })
  sessions.add(sandboxID)
  return sandboxID
}
async function release(sid) {
  await owner.remove(sid)
  sessions.delete(sid)
}
async function drop(id) {
  await owner.ui('volumes/' + id, undefined, 'DELETE')
  volumes.delete(id)
}
async function shell(sid, code) {
  const r = await owner.ui('sandboxes/' + sid + '/tool', { type:'shell', code })
  assert.equal(r.exitCode, 0)
  return Buffer.from(r.stdout, 'base64').toString().trim()
}
const usage = async () => {
  const q = await owner.quota()
  return [q.volumes, q.volumeMB]
}

try {
  const [count, mb] = await usage()
  await reject(create({keepWorkspace:true, visibility:"private"}), 400)
  await reject(create({keepWorkspace:true, diskSizeMB:8193}), 400)
  const ordinary = await create({diskSizeMB:64})
  await release(ordinary)
  assert.deepEqual(await named(ordinary), [])
  assert.deepEqual(await usage(), [count, mb])
  for (const mode of ['running','filesystem','full']) {
    const sid = await create({diskSizeMB:64, keepWorkspace:true})
    const {node} = await admin.ui('sandboxes/' + sid)
    const proof = randomBytes(12).toString('hex')
    await shell(sid, 'cd /home/user && printf %s '+proof+' > proof && chmod 600 proof && ln -s proof link')
    if (mode !== 'running') await owner.api('/sandboxes/'+sid+'/pause', {mode})
    let reserved
    if (mode === 'running') {
      // 同名卷绝不能被覆盖。删除冲突解除后，重试只能发布原工单绑定的 ID。
      const existing = await owner.ui('volumes', {name:'workspace-'+sid, sizeMB:16})
      volumes.add(existing.id)
      await reject(owner.remove(sid), 503)
      const pending = await receipt(sid)
      assert.equal(pending.phase, 'workspace')
      reserved = pending.scope.retainedVolumeID
      assert.ok(reserved && reserved !== existing.id)
      assert.deepEqual((await named(sid)).map(v=>v.id), [existing.id])
      assert.ok(existsSync(workPath(sid,node)))
      await drop(existing.id)
    }
    await release(sid)
    const done = await until(async () => {
      const r = await receipt(sid)
      return r?.completedAt && r
    }, '工作盘保留工单', 60)
    const matches = await named(sid)
    assert.equal(matches.length, 1)
    const [volume] = matches
    volumes.add(volume.id)
    assert.equal(volume.id, done.scope.retainedVolumeID)
    if (reserved) assert.equal(volume.id, reserved)
    assert.equal(done.scope.retainedReady, true)
    assert.deepEqual([volume.type,volume.node,volume.sizeMB,volume.shareable,volume.status],
      ['local',node,64,false,'ready'])
    assert.ok(!existsSync(workPath(sid,node)))
    await owner.remove(sid)
    assert.deepEqual(await usage(), [count+1,mb+64])
    const mount = {volumeMounts:[{name:volume.id,path:'/home/user'}]}
    await reject(other.api('/sandboxes', mount), 404)
    const next = await create(mount)
    assert.equal(await shell(next,'cd /home/user && test -L link && test "$(stat -c %a proof)" = 600 && cat link'),proof)
    await reject(owner.ui('volumes/'+volume.id,undefined,'DELETE'),409)
    await release(next)
    assert.deepEqual((await named(sid)).map(v=>v.id),[volume.id])
    await drop(volume.id)
    assert.deepEqual(await usage(), [count,mb])
    console.log('PASS 工作盘保留、配额、重新挂载与跨团队隔离',mode)
  }
} finally {
  for (const sid of sessions) await owner.remove(sid).catch(()=>{})
  for (const id of volumes) await drop(id).catch(()=>{})
  await Promise.all([owner.logout(),other.logout(),admin.logout()])
}
