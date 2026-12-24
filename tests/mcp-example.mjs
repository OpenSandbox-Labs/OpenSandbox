import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { randomUUID } from 'node:crypto'

const { E2B_API_KEY, OPENSANDBOX_MCP_URL='http://127.0.0.1:18789/mcp', OPENSANDBOX_BIN } = process.env
if (!E2B_API_KEY) throw new Error('缺少 E2B_API_KEY')
const client = new Client({name:'opensandbox-agent',version:'1.0.0'})
const transport = OPENSANDBOX_BIN
  ? new StdioClientTransport({command:OPENSANDBOX_BIN,args:['mcp'],env:{E2B_API_KEY,OPENSANDBOX_MCP_URL}})
  : new StreamableHTTPClientTransport(new URL(OPENSANDBOX_MCP_URL), {
      requestInit:{headers:{authorization:'Bearer '+E2B_API_KEY}}
    })
async function call(name, args) {
  const result = await client.callTool({name,arguments:args})
  const data = result.structuredContent
  if (result.isError) throw new Error(data.error.reason+' '+data.requestID)
  return data
}
const idempotencyKey = randomUUID()
let sandboxID
try {
  await client.connect(transport)
  console.log((await client.listTools()).tools.map(t => t.name))
  const created = await call('sandbox_create',{templateID:'base',idempotencyKey})
  sandboxID = created.sandboxID
  await call('file_write',{sandboxID,path:'check.js',content:'console.log(6*7)'})
  const {pid} = await call('command_run',{sandboxID,command:'node check.js',background:true,seconds:30})
  let stdoutOffset=0, stderrOffset=0
  for (;;) {
    const page = await call('command_wait',{sandboxID,pid,stdoutOffset,stderrOffset,waitSeconds:5})
    if (page.truncated) console.error('部分早期输出已过保留窗口')
    process.stdout.write(page.stdout ?? Buffer.from(page.stdoutBase64,'base64'))
    process.stderr.write(page.stderr ?? Buffer.from(page.stderrBase64,'base64'))
    stdoutOffset = page.nextStdout
    stderrOffset = page.nextStderr
    if (Number.isInteger(page.exitCode)) break
  }
  await call('sandbox_pause',{sandboxID})
  await call('sandbox_connect',{sandboxID})
  console.log((await call('file_read',{sandboxID,path:'check.js'})).content)
} finally {
  try {
    if (sandboxID) await call('sandbox_delete',{sandboxID})
  } finally {
    await client.close()
  }
}
