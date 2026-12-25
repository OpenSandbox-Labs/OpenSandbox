import assert from 'node:assert/strict'
import { setTimeout as sleep } from 'node:timers/promises'
import { Sandbox } from '@e2b/code-interpreter'
import { opts } from '../options.mjs'

async function api(path, method = 'GET', body) {
  const response = await fetch(opts.apiUrl + path, {
    method, redirect: 'error', signal: AbortSignal.timeout(opts.requestTimeoutMs),
    headers: { 'x-api-key': opts.apiKey, 'content-type': 'application/json' },
    body: JSON.stringify(body)
  })
  if (method === 'GET' && response.status === 409) return null
  if (!response.ok) throw new Error(method + ' ' + path + ' HTTP ' + response.status)
  if (method !== 'DELETE') return response.json()
}

const { sandboxID } = await api('/sandboxes', 'POST', {
  timeout: 240, idleSeconds: 8, autoPause: true, autoResume: true
})
const path = '/sandboxes/' + sandboxID
const run = async (box, code) => (await box.runCode(code, { language: 'javascript' })).text
try {
  const box = await Sandbox.connect(sandboxID, opts)
  await box.files.write('/home/user/draft', 'invoice')
  assert.equal(await run(box, 'let total = 41; total'), '41')
  // 仅查询管控状态，执行命令探活会重置空闲时钟。
  const deadline = Date.now() + 120000
  let info
  while (Date.now() < deadline) {
    await sleep(1000)
    info = await api(path)
    if (info?.state === 'paused') break
  }
  assert.equal(info?.state, 'paused')
  assert.equal(info.pauseMode, 'full')
  console.log('idle -> paused (full)')
  const next = await Sandbox.connect(sandboxID, opts)
  assert.equal(await next.files.read('/home/user/draft'), 'invoice')
  assert.equal(await run(next, '++total'), '42')
  console.log('PASS resumed invoice, total = 42')
} finally {
  await api(path, 'DELETE')
}
