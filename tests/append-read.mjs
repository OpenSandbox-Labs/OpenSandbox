// 后台追加时，普通文件 API 只能返回完整前缀或版本冲突。不能把正在变化的文件当成进程就绪信号。
import {Sandbox} from '@e2b/code-interpreter'
import {assert,client,root,save,until} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[0-9a-f]{12}$/)
const me=await client()
let box
const sample={consistent:0,conflicts:0}
const verify=text=>{
  const records=text.split('\n')
  assert.equal(records.pop(),'')
  assert.ok(records.length>0)
  for (const [i,value] of records.entries()) assert.equal(value,i+':'+'.'.repeat(48))
  return records.length
}
try{
  box=await Sandbox.create('base',{...me.opts,timeoutMs:120000})
  const headers={'e2b-sandbox-id':box.sandboxId,'x-access-token':box.envdAccessToken}
  await box.files.write('append.cjs',`const fs=require('node:fs')
let n=0
const fd=fs.openSync('live.log','a')
const loop=setInterval(()=>{
  fs.writeSync(fd,n+':'+'.'.repeat(48)+'\\n')
  if(++n===32)fs.writeFileSync('ready','1')
  if(n>=10000||fs.existsSync('stop')){clearInterval(loop);fs.closeSync(fd)}
},1)`)
  const proc=await box.commands.run('node append.cjs',{background:true,timeoutMs:20000})
  const complete=proc.wait().catch(e=>e)
  await until(()=>box.files.exists('ready'),'启动写者')
  let last=0
  for(let i=0;i<100;i++){
    const response=await fetch(root+'/files?path=live.log',{headers,signal:AbortSignal.timeout(8000)})
    if(response.status===409){sample.conflicts++;await response.body.cancel();continue}
    assert.equal(response.status,200)
    const count=verify(await response.text())
    assert.ok(count>=last)
    last=count
    sample.consistent++
  }
  await box.files.write('stop','1')
  assert.equal((await complete).exitCode,0)
  sample.final=verify(await box.files.read('live.log'))
  assert.ok(sample.final>=last&&sample.final>=32)
  assert.equal(sample.conflicts+sample.consistent,100)
  save('append-read',sample)
  console.log('PASS 并发追加只读取完整前缀或报告版本冲突，写者退出后 SDK 读回所有行',sample)
}finally{
  if(box)await me.remove(box.sandboxId)
  await me.logout()
}
