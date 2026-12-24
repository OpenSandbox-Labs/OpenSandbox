// 用官方 SDK 验证文件操作指南。签名 URL 和认证头只发给已核验的本地网关。
import { Sandbox } from 'e2b'
import { assert, client, root, sleep } from './runtime.mjs'
import { gzipSync } from 'node:zlib'

assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
const me = await client()
const box = await Sandbox.create('base', { ...me.opts, timeoutMs: 240000 })
const dir = '/home/user/guide'
const path = dir + '/数据 + input.bin'
const headers = { 'e2b-sandbox-id': box.sandboxId, 'x-access-token': box.envdAccessToken }
async function transfer(url, expected, options = {}) {
  assert.equal(new URL(url).origin, root)
  const response = await fetch(url, { headers, redirect: 'error', signal: AbortSignal.timeout(30000), ...options })
  assert.equal(response.status, expected, '文件传输状态')
  return response
}
try {
  const data = new Uint8Array([0, 255, 65, 10])
  await box.files.write(path, new Blob([data]).stream(), { gzip: true, user: 'user' })
  const stream = await box.files.read(path, { format: 'stream', user: 'user' })
  assert.deepEqual(new Uint8Array(await new Response(stream).arrayBuffer()), data)
  await assert.rejects(box.files.read(path, { user: 'root' }))
  await assert.rejects(box.files.write(path, 'wrong', { user: 'root' }))
  await assert.rejects(box.files.list(dir, { user: 'root' }))
  await assert.rejects(box.commands.run('id', { user: 'root' }))
  const run = await box.commands.run('ln -s /etc/passwd alias && printf "$MARK"', {
    cwd: dir, envs: { MARK: 'ready' }, user: 'user'
  })
  assert.equal(run.stdout, 'ready')
  for (const alias of [await box.files.getInfo(dir + '/alias'), (await box.files.list(dir)).find(e => e.name === 'alias')]) {
    assert.equal(alias.type, 'symlink')
    assert.equal(alias.symlinkTarget, '/etc/passwd')
  }
  await assert.rejects(box.files.read(dir + '/alias'))
  await assert.rejects(box.files.write(dir + '/alias', 'blocked'))
  const job = await box.commands.run('read -r line && printf "%s" "$line"', { background: true, stdin: true, timeoutMs: 15000 })
  await box.commands.sendStdin(job.pid, 'from-agent\n')
  assert.equal((await job.wait()).stdout, 'from-agent')
  console.log('PASS SDK 压缩流、用户限制、链接元信息、命令输入与输出')

  const opts = { useSignatureExpiration: 120, user: 'user' }
  const up = await box.uploadUrl(path, opts)
  const down = await box.downloadUrl(path, opts)
  await transfer(down, 404, { headers: {} })
  await transfer(down, 404, { headers: { ...headers, 'e2b-sandbox-id': 'rl-not-this' } })
  await transfer(down, 404, { method: 'POST', body: 'wrong' })
  await transfer(up, 404)
  const tampered = new URL(down)
  tampered.searchParams.set('path', dir + '/changed')
  await transfer(tampered, 404)
  const compressed = body => ({ method: 'POST', body, headers: {
    ...headers, 'content-type': 'application/octet-stream', 'content-encoding': 'gzip'
  } })
  await transfer(up, 400, compressed('broken'))
  await transfer(up, 413, compressed(gzipSync(Buffer.alloc(1024 * 1024 + 1))))
  assert.deepEqual(new Uint8Array(await (await transfer(down, 200)).arrayBuffer()), data)
  const form = new FormData()
  form.append('file', new Blob(['direct']), 'ignored')
  await transfer(up, 200, { method: 'POST', body: form })
  assert.equal(await (await transfer(down, 200)).text(), 'direct')
  await transfer(await box.downloadUrl(path), 404)
  const brief = await box.downloadUrl(path, { useSignatureExpiration: 1 })
  await sleep(1200)
  await transfer(brief, 404)
  const links = '/sandboxes/' + box.sandboxId + '/file-links'
  const grant = await me.api(links, { method: 'GET', path, sdkUrl: down })
  await transfer(down, 200, { headers: {} })
  await me.api(links + '/' + grant.id, undefined, 'DELETE')
  await transfer(down, 404)
  console.log('PASS SDK 限时 URL 直传、解压上限、签名绑定、过期和登记后撤销')
} finally {
  await me.remove(box.sandboxId)
  await me.logout()
}
