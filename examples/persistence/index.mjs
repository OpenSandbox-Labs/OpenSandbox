import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { Sandbox } from '@e2b/code-interpreter'
import { opts } from '../options.mjs'

async function request(path, headers, method = 'POST', body = {}) {
  const response = await fetch(opts.apiUrl + path, {
    method, redirect: 'error', signal: AbortSignal.timeout(opts.requestTimeoutMs),
    headers: { ...headers, 'content-type': 'application/json' },
    body: method === 'POST' ? JSON.stringify(body) : undefined
  })
  if (!response.ok) throw new Error(method + ' ' + path + ' HTTP ' + response.status)
  if (method === 'POST') return response.json()
}

const name = process.env.OPENSANDBOX_VOLUME
const marker = randomUUID()
const file = '/mnt/data/' + marker + '.json'
const report = JSON.stringify({ batch: marker, items: 42 })
let sessionHeaders, volume, box
try {
  if (!name) {
    const { ticket } = await request('/ops/tickets', { 'x-api-key': opts.apiKey })
    const { session } = await request('/ops/login', { 'x-opensandbox-ticket': ticket })
    sessionHeaders = { 'x-opensandbox-session': session }
    volume = await request('/console/volumes', sessionHeaders, 'POST', {
      name: 'report-' + marker.slice(0, 12), sizeMB: 16
    })
  }
  const create = () => Sandbox.create({
    ...opts, timeoutMs: 240000, volumeMounts: { '/mnt/data': name || volume.name }
  })
  box = await create()
  const first = box.sandboxId
  await box.files.write(file, report)
  await box.kill()
  box = undefined
  box = await create()
  assert.notEqual(box.sandboxId, first)
  assert.equal(await box.files.read(file), report)
  await box.files.remove(file)
  console.log('PASS new sandbox read 42 items from the volume')
} finally {
  // 只删除本次创建的卷，调用方提供的卷始终保留。
  try {
    if (box) await box.kill()
    if (volume) await request('/console/volumes/' + volume.id, sessionHeaders, 'DELETE')
  } finally {
    if (sessionHeaders) await request('/ops/login', sessionHeaders, 'DELETE')
  }
}
