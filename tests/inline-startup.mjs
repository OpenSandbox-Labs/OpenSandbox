// 单独计量原生同步命令，不与 E2B 两请求路径混合计算。
import { randomUUID } from 'node:crypto'
import { client, assert, save, until } from './runtime.mjs'
const n=Number(process.env.SAMPLES||10)
assert.ok(Number.isSafeInteger(n)&&n>0)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const user=await client()
const samples=[]
try{
  const template=await user.ui('templates',{name:'inline-'+Date.now(),cpuCount:0.5})
  const pool='templates/'+template.id+'/prewarm'
  for(let i=0;i<n;i++){
    await user.ui(pool,{minIdle:0,maxIdle:1,ttlSeconds:60})
    await until(async()=>(await user.ui(pool)).idle===1,'预热就绪')
    const expected=randomUUID()
    const body={templateID:template.id,firstCommand:{cmd:'/bin/sh',args:['-c','printf '+expected+' > startup-proof && cat startup-proof']}}
    const start=performance.now()
    const box=await user.api('/sandboxes',body,'POST')
    try{
      assert.equal(box.firstCommand.exitCode,0)
      assert.equal(Buffer.from(box.firstCommand.stdout,'base64').toString(),expected)
      const ms=performance.now()-start
      assert.equal((await user.api('/sandboxes/'+box.sandboxID)).startup.layer,'warm')
      samples.push(Math.round(ms*100)/100)
    }finally{await user.remove(box.sandboxID)}
  }
  const sorted=[...samples].sort((a,b)=>a-b)
  const summary=Object.fromEntries([50,95,99].map(p=>['p'+p,sorted[Math.ceil(n*p/100)-1]]))
  save('inline-startup',{n,summary,samples,targetMs:{p50:50},withinTarget:samples.length===n && summary.p50<50})
  console.log('PASS synchronous POST warm through verified output',n,summary)
}finally{await user.logout()}
