// 在独占的 Linux 签名机上运行，继承 manager 的数据库、制品桶和签名配置。
// OPENSANDBOX_DISTRIBUTION_TEST=disposable node tests/distribution/private.mjs ./target/debug/opensandbox
import { createHash, randomBytes } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import { accessSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join, isAbsolute } from 'node:path'
import { assert, client, until } from '../runtime.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_DISTRIBUTION_TEST, 'disposable')
assert.equal(process.getuid(), 0)
assert.ok(isAbsolute(env.OPENSANDBOX_STATE) && env.OPENSANDBOX_ARTIFACT_ENDPOINT)
if (env.OPENSANDBOX_DISTRIBUTION_DIR) assert.ok(isAbsolute(env.OPENSANDBOX_DISTRIBUTION_DIR))
accessSync(env.OPENSANDBOX_DISTRIBUTION_SIGNING_KEY || '/etc/opensandbox/distribution.key')
const binary = process.argv[2] || './target/debug/opensandbox'
const tmp = mkdtempSync(join(env.OPENSANDBOX_STATE, 'runs', env.OPENSANDBOX_NAMESPACE, 'private-'))
const name = 'private-' + randomBytes(6).toString('hex')
const hash = value => createHash('sha256').update(value).digest('hex')
const cleanup = [() => rmSync(tmp, {recursive:true, force:true})]
async function login(role) {
  const session = await client(role)
  cleanup.push(() => session.logout())
  return session
}
function cli(...args) {
  const result = spawnSync(binary, args, {encoding:'utf8', timeout:120000})
  // 导入进程继承制品库和数据库连接配置，失败时也不转储环境或原始输出。
  assert.equal(result.status, 0, args[0] + ' 失败')
  return result.stdout.trim().split('\n').at(-1)
}

try {
  const owner = await login('demo'), other = await login('other'), admin = await login('admin')
  const team = (await owner.ui('me')).team
  assert.ok(team && team !== (await other.ui('me')).team)
  const nodes = async () => (await admin.ui('pools')).flatMap(p => p.nodes)
  const find = async id => (await nodes()).find(n => n.id === id)
  assert.ok((await nodes()).filter(n => n.online && n.mode === 'ready').length >= 2)
  const src = join(tmp, 'src'), layout = join(tmp, 'layout')
  mkdirSync(join(src, 'app'), {recursive:true})
  // 同一内容包在两个路径上必须保留各自的文件权限。大于内联阈值，触发真实数据读取。
  const data = Buffer.concat([Buffer.from(name), randomBytes(256 * 1024)])
  writeFileSync(join(src, 'app', 'code'), data, {mode:0o755})
  writeFileSync(join(src, 'app', 'data'), data, {mode:0o644})
  const digest = cli('oci-pack', src, layout)
  assert.match(digest, /^sha256:[a-f0-9]{64}$/)
  await admin.ui('artifacts', {name, team, digest})
  cleanup.push(() => admin.ui('artifacts', {team, digest}, 'DELETE'))
  const published = JSON.parse(cli('oci-import', team, digest, layout))
  assert.equal(published.artifact.digest, digest)
  assert.ok(!('archiveSha' in published))
  // 与 src/oci/views.rs 的签名绑定一致。不能以公共底图或同工作区其他应用的缓存充当证据。
  const scope = hash(team)
  const image = hash(JSON.stringify(['oci-app-v1', scope, published.artifact]))
  assert.equal(published.scope, scope)
  assert.equal(published.image, image)
  const mounted = id => until(async () => {
    const n = (await admin.ui('distribution')).nodes.find(n => n.id === id)
    return n?.stats?.images?.some(i => i.scope === scope && i.image === image &&
      Number.isFinite(i.mountMs) && i.cachedBytes > 0 && i.packIds.length > 0)
  }, id + ' 未上报本轮私有签名视图挂载及数据缓存', 60)

  assert.ok(!(await other.ui('artifacts')).some(a => a.digest === digest))
  await assert.rejects(async () => {
    const leaked = await other.ui('templates', {name, artifactDigest:digest})
    cleanup.push(() => other.ui('templates/' + leaked.id, undefined, 'DELETE'))
  }, e => e.status === 409)
  const template = await owner.ui('templates', {name, cpuCount:0.5, artifactDigest:digest})
  cleanup.push(() => owner.ui('templates/' + template.id, undefined, 'DELETE'))
  assert.equal(template.status, 'ready')
  const options = {templateID:template.id, expectedArtifactDigest:digest, timeout:180}
  // 模板查询以工作区为边界，目录对外工作区与不存在的模板统一返回 400。
  await assert.rejects(async () => {
    const leaked = await other.api('/sandboxes', {templateID:template.id})
    cleanup.push(() => other.remove(leaked.sandboxID))
  }, e => e.status === 400)
  console.log('PASS 其他工作区无法列出私有应用层、引用摘要或使用模板')

  const volume = await owner.ui('volumes', {name:name + '-vol', sizeMB:16})
  cleanup.push(() => owner.ui('volumes/' + volume.id, undefined, 'DELETE'))
  const mount = [{name:volume.id, path:'/mnt/private'}]
  const work = '/home/user/' + name
  async function read(volumeMounts, extra) {
    const box = await owner.api('/sandboxes', {...options, volumeMounts})
    const id = box.sandboxID
    try {
      assert.equal(box.artifactDigest, digest)
      const {node} = await admin.ui('sandboxes/' + id)
      const code = `set -eu
        test "$(stat -c %a /app/code)" = 555
        test "$(stat -c %a /app/data)" = 444
        test -x /app/code && ! test -x /app/data || exit 1
        for file in /app/code /app/data; do
          test "$(sha256sum "$file" | cut -d' ' -f1)" = ${hash(data)}
        done
        if touch /app/new 2>/dev/null; then exit 1; fi
        test ! -e ${work}
        echo local > ${work}
        ${extra}
        printf verified`
      const proof = await owner.ui('sandboxes/' + id + '/tool', {type:'shell', code})
      assert.equal(proof.exitCode, 0, '私有层内容、路径权限、卷或工作盘检查失败')
      assert.equal(Buffer.from(proof.stdout, 'base64').toString(), 'verified')
      await mounted(node)
      return node
    } finally {
      await owner.remove(id)
    }
  }
  const source = await read(mount, 'echo ' + name + ' > /mnt/private/proof')
  assert.equal(await read(mount, 'test "$(cat /mnt/private/proof)" = ' + name), source)
  console.log('PASS 自定义本地卷重挂保留数据，新实例工作盘不继承旧文件')

  // 本地卷固定节点。仅停调首台 Worker，不排空现有实例，第二台不携带本地卷。
  const original = await find(source)
  assert.equal(original.mode, 'ready')
  const setMode = (revision, mode) => admin.ui('nodes/' + source,
    {revision, mode, reason:'私有应用层跨节点验收'}, 'PATCH')
  cleanup.push(async () => {
    const current = await find(source)
    if (current.mode === 'ready') return
    assert.ok(current.mode === 'paused' && current.revision === original.revision + 1, '源节点配置已变化，请核查调度状态')
    await setMode(current.revision, 'ready')
    assert.equal((await find(source)).mode, 'ready')
  })
  await setMode(original.revision, 'paused')
  const target = await read([], 'test ! -e /mnt/private/proof')
  assert.ok(target && target !== source)
  console.log('PASS 两台 Worker 实际挂载同一私有签名视图，内容一致且执行权限独立', source, target)
} finally {
  const failures = []
  for (const undo of cleanup.reverse()) {
    try { await undo() } catch (e) { failures.push(e) }
  }
  if (failures.length) throw failures[0]
}
