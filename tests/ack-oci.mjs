// 仅在 ACK 的隔离验收空间发布本次制品。通过正式 SDK 校验试跑、执行、深停和新 Pod 恢复。
import { spawnSync } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, root, save } from './runtime.mjs'

const env = process.env
assert.equal(env.OPENSANDBOX_EXECUTOR, 'kubernetes')
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(root, 'http://127.0.0.1:' + env.OPENSANDBOX_PORT)
const run = resolve(env.OPENSANDBOX_STATE, 'runs', env.OPENSANDBOX_NAMESPACE)
const tmp = mkdtempSync(join(run, 'ack-oci-'))
const [owner, admin, other] = await Promise.all(['demo', 'admin', 'other'].map(client))
const team = (await owner.ui('me')).team
const name = 'ack-oci-' + randomBytes(5).toString('hex')
const before = await owner.quota()
const timeout = 300_000
const cli = (...args) => {
  const r = spawnSync('./target/debug/opensandbox', args, { encoding: 'utf8', timeout: 30_000 })
  assert.equal(r.status, 0, args[0] + ' 失败')
  return r.stdout.trim().split('\n').at(-1)
}
// 创建、试跑和恢复包含冷启动。只向已由 runtime.mjs 验明身份的回环地址发送控制请求。
async function post(path, headers, body) {
  const r = await fetch(root + path, {
    method: 'POST', headers: { 'content-type': 'application/json', ...headers },
    body: JSON.stringify(body), signal: AbortSignal.timeout(timeout), redirect: 'error',
  })
  assert.ok(r.ok, path + ' HTTP ' + r.status)
  return r.json()
}
let sid, template, approved
try {
  const src = join(tmp, 'source'), layout = join(tmp, 'layout')
  for (const d of ['app', 'deps']) mkdirSync(join(src, d), { recursive: true })
  const data = randomBytes(2 * 1024 * 1024 + 19)
  const expected = createHash('sha256').update(data).digest('hex')
  writeFileSync(join(src, 'deps', 'data.bin'), data)
  writeFileSync(join(src, 'deps', 'read.cjs'), 'module.exports = require("fs").readFileSync("/deps/data.bin")')
  writeFileSync(join(src, 'app', 'main.cjs'), 'console.log(require("crypto").createHash("sha256").update(require("/deps/read.cjs")).digest("hex"))')
  const digest = cli('oci-pack', src, layout)
  assert.match(digest, /^sha256:[a-f0-9]{64}$/)
  await admin.ui('artifacts', { name, team, digest })
  approved = { team, digest }
  const { artifact } = JSON.parse(cli('oci-import', team, digest, layout))
  assert.deepEqual(artifact.layers.map(l => l.role), ['deps', 'app'])
  assert.equal(artifact.digest, digest)
  await assert.rejects(other.ui('templates', { name, artifactDigest: digest }), e => e.status === 409)
  const built = await post('/console/templates', owner.login, {
    name, artifactDigest: digest, cpuCount: 1, memoryMB: 512,
    initCommand: 'node /app/main.cjs > startup', readyCommand: 'test -s startup',
  })
  template = built.id
  assert.equal(built.status, 'ready')
  const spec = { templateID: template, timeout: 900, idleSeconds: 600, expectedArtifactDigest: digest }
  const instance = await post('/sandboxes', { 'x-api-key': owner.opts.apiKey }, spec)
  sid = instance.sandboxID
  assert.match(sid, /^rl-[a-f0-9]{20}$/)
  assert.equal(instance.artifactDigest, digest)
  const bundle = join(run, 'worker', env.OPENSANDBOX_NODE || 'node-local', sid)
  const active = join(bundle, 'active')
  const uid = () => readFileSync(active, 'utf8').trim()
  const first = uid()
  assert.ok(first)
  const opts = { ...owner.opts, requestTimeoutMs: timeout, timeoutMs: 900_000 }
  let box = await Sandbox.connect(sid, opts)
  const verify = async () => {
    assert.equal((await box.files.read('startup')).trim(), expected)
    const output = await box.commands.run('test "$(id -u)" = 1000 && ! touch /app/new && ! touch /deps/new && ! (echo bad >/deps/data.bin) && node /app/main.cjs')
    assert.equal(output.stdout.trim(), expected)
    assert.equal((await owner.api('/sandboxes/' + sid)).artifactDigest, digest)
  }
  const cell = async code => (await box.runCode(code, { language: 'javascript', requestTimeoutMs: timeout })).text
  await verify()
  assert.equal(await cell('let kept = 41; kept'), '41')
  const firstInfo = await owner.api('/sandboxes/' + sid)
  await box.pause({ mode: 'full', requestTimeoutMs: timeout })
  assert.ok(!existsSync(active))
  assert.equal((await owner.api('/sandboxes/' + sid)).state, 'paused')
  box = await Sandbox.connect(sid, opts)
  assert.ok(uid() && uid() !== first)
  await verify()
  assert.equal(await cell('++kept'), '42')
  assert.equal((await owner.api('/sandboxes/' + sid)).generation, firstInfo.generation + 1)
  await admin.ui('artifacts', approved, 'DELETE')
  approved = null
  await assert.rejects(owner.api('/sandboxes', spec), e => e.status === 409)
  await verify()
  await owner.remove(sid)
  sid = null
  assert.ok(!existsSync(active))
  const after = await owner.quota()
  for (const key of ['sessions', 'active', 'cpuCount', 'memoryMB', 'diskSizeMB']) assert.equal(after[key], before[key])
  save('ack-oci', { digest, bytes: data.length, readOnly: true, podChanged: true, memoryRestored: true,
    revokedCreationDenied: true, released: true })
  console.log('PASS ACK 双层制品、只读运行、新 Pod 完整恢复、跨租户拒绝、撤回授权与回收')
} finally {
  if (sid) await owner.remove(sid)
  if (template) await owner.ui('templates/' + template, undefined, 'DELETE')
  if (approved) await admin.ui('artifacts', approved, 'DELETE')
  rmSync(tmp, { recursive: true, force: true })
  await Promise.all([owner, other, admin].map(u => u.logout()))
}
