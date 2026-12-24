// 使用临时回环服务验证错误统计、退出码与敏感信息过滤，不计作真实服务成绩。
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { spawn } from 'node:child_process'
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync, readdirSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
const dir=mkdtempSync(join(tmpdir(),'os-endurance-'))
const ns='opensandbox_test_aabbccddeeff'
let lists=0
const server=createServer((req,res)=>{
  if(req.url==='/readyz') return res.end(JSON.stringify({instance:'marker',status:'ready',workers:1,postgres:'up',redis:'up'}))
  assert.equal(req.url,'/v2/sandboxes')
  assert.equal(req.headers['x-api-key'],'private-test-value')
  if(++lists%3===0) res.statusCode=503
  res.end('[]')
})
try {
  server.listen(0,'127.0.0.1')
  await once(server,'listening')
  const {port}=server.address()
  mkdirSync(join(dir,'runs',ns),{recursive:true})
  writeFileSync(join(dir,'runs',ns,'api-'+port+'.instance'),'marker')
  writeFileSync(join(dir,'demo.key'),'private-test-value')
  const child=spawn(process.execPath,[fileURLToPath(new URL('./endurance.mjs',import.meta.url))],{stdio:'inherit',env:{
    OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:dir,OPENSANDBOX_REPORT_DIR:dir,
    OPENSANDBOX_URL:'http://127.0.0.1:'+port,ENDURANCE_SECONDS:'1',ENDURANCE_INTERVAL_MS:'20',ENDURANCE_CLIENTS:'2'
  }})
  assert.equal((await once(child,'exit'))[0],1)
  const raw=readFileSync(join(dir,readdirSync(dir).find(f=>f.endsWith('.json'))),'utf8')
  assert.ok(!raw.includes('private-test-value'))
  const {metrics,complete,passed}=JSON.parse(raw)
  const a=metrics.all
  assert.ok(complete && !passed && lists>=3)
  assert.equal(a.outcomes.http503,Math.floor(lists/3))
  assert.equal(a.availability,a.outcomes.ok/a.requests)
  assert.ok(a.p50Ms<=a.p95Ms && a.p95Ms<=a.p99Ms && a.p99Ms<=a.maxMs)
  console.log('PASS 模拟请求统计、失败阈值和报告脱敏')
} finally { server.close(); rmSync(dir,{recursive:true,force:true}) }
