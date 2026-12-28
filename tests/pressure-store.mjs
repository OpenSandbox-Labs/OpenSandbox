// 仅在专用 MinIO 测试桶前注入故障。保持签名中的 Host 和路径，不记录认证头或 URL。
import { createServer, request } from 'node:http'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import assert from 'node:assert/strict'

assert.match(process.env.COMPOSE_PROJECT_NAME || '',/^osciregistry[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_ARTIFACT_ENDPOINT,'http://127.0.0.1:45295')
const path = file=>join(process.argv[2],file)
const server = createServer(async (req,res)=>{
  const part = req.url.split('?')[0]
  if (req.method==='PUT') {
    if (existsSync(path('delay')) && part.includes('/probes/')) {
      writeFileSync(path('inside'),'1')
      for (let i=0;i<250 && existsSync(path('delay'));i++) await sleep(40)
    }
    const match = part.match(/\/checkpoints\/(rl-[a-f0-9]+)\/\d+\/manifest$/)
    if (match && existsSync(path('deny')) && readFileSync(path('deny'),'utf8')===match[1]) {
      writeFileSync(path('rejected'),match[1])
      req.resume()
      res.writeHead(403).end()
      return
    }
  }
  const upstream = request({host:'127.0.0.1',port:45295,path:req.url,method:req.method,headers:req.headers},reply=>{
    res.writeHead(reply.statusCode,reply.headers)
    reply.on('error',()=>res.destroy()).pipe(res)
  })
  upstream.on('error',()=>res.headersSent ? res.destroy() : res.writeHead(502).end())
  req.on('error',()=>upstream.destroy()).pipe(upstream)
})
server.listen(0,'127.0.0.1',()=>writeFileSync(path('port'),String(server.address().port)))
