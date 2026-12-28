import { channel } from 'node:diagnostics_channel'

// 旁路读取官方 SDK 的真实响应，只保留三段耗时，不能采集令牌或引入额外的 Fork 请求。
const events = channel('undici:request:headers')

export async function timedFork(parent,count) {
  let serverMs = {}
  function inspect({request,response}) {
    if (!request.path.endsWith('/fork')) return
    const headers = response.headers
    for (let i=0; i<headers.length; i+=2) {
      if (String(headers[i]).toLowerCase() !== 'server-timing') continue
      serverMs = Object.fromEntries([...String(headers[i+1]).matchAll(/(capture|restore|finalize);dur=(\d+)/g)]
        .map(([,stage,ms])=>[stage, Number(ms)]))
    }
  }
  events.subscribe(inspect)
  try {
    const children = await parent.fork({count,timeoutMs:300000,requestTimeoutMs:180000})
    return {children,serverMs}
  } finally {
    events.unsubscribe(inspect)
  }
}
