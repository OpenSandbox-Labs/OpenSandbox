import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { opts } from '../options.mjs'

const version = '2025-11-25'
async function rpc(method, params, id = randomUUID()) {
  const response = await fetch(opts.apiUrl + '/mcp', {
    method: 'POST', redirect: 'error', signal: AbortSignal.timeout(opts.requestTimeoutMs),
    headers: {
      authorization: 'Bearer ' + opts.apiKey, 'content-type': 'application/json',
      accept: 'application/json, text/event-stream', 'mcp-protocol-version': version
    },
    body: JSON.stringify({ jsonrpc: '2.0', method, params, ...(id && { id }) })
  })
  if (!response.ok) throw new Error(method + ' HTTP ' + response.status)
  if (!id) return
  const message = await response.json()
  assert.equal(message.id, id)
  if (message.error) throw new Error(method + ' RPC ' + message.error.code)
  return message.result
}
async function tool(name, args) {
  const result = await rpc('tools/call', { name, arguments: args })
  if (result.isError) throw new Error(name + ' ' + result.structuredContent.error.reason)
  return result.structuredContent
}
await rpc('initialize', {
  protocolVersion: version, capabilities: {}, clientInfo: { name: 'sales-agent', version: '1' }
})
await rpc('notifications/initialized', {}, null)
const { tools } = await rpc('tools/list', {})
for (const name of ['sandbox_create', 'file_write', 'command_run', 'sandbox_delete']) {
  assert.ok(tools.some(t => t.name === name), name)
}
const { sandboxID } = await tool('sandbox_create', { templateID: 'base', idempotencyKey: randomUUID() })
try {
  await tool('file_write', { sandboxID, path: 'sales.json', content: '[12,18,12]' })
  // 使用参数数组，避免把数据拼入 shell 命令。
  const result = await tool('command_run', {
    sandboxID, argv: ['node', '-e', "console.log(require('./sales.json').reduce((a,b)=>a+b,0))"]
  })
  assert.equal(result.stdout.trim(), '42')
  console.log('PASS MCP sales total = 42')
} finally {
  await tool('sandbox_delete', { sandboxID })
}
