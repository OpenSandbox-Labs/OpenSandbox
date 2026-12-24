// 两个工作区通过可审阅配方共享模板，灰度和显式版本由真实执行结果区分。
import {randomBytes} from 'node:crypto'
import {assert,client} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const a=await client(),b=await client('other')
const name='rollout-'+randomBytes(5).toString('hex')
const script=v=>({startCommand:'echo '+v+' > revision',readyCommand:'grep -q '+v+' revision'})
const first=await a.ui('templates',{name,cpuCount:0.5,...script('one')})
const path='templates/'+first.id
const recipe=async()=> (await b.ui('templates/community')).find(t=>t.id===first.build)
let copy
async function check(user,templateID,expected,templateVersion){
  const {sandboxID}=await user.api('/sandboxes',{templateID,templateVersion,timeout:120})
  try{
    const r=await user.ui('sandboxes/'+sandboxID+'/tool',{type:'shell',code:'cat revision'})
    assert.equal(Buffer.from(r.stdout,'base64').toString().trim(),expected)
  }finally{await user.remove(sandboxID)}
}
try{
  assert.equal(await recipe(),undefined)
  await a.ui(path+'/community',{expectedBuild:first.build})
  const shared=await recipe()
  assert.equal(shared.startCommand,script('one').startCommand)
  for(const key of ['team','_env','_image','volumeMounts','history','createdBy'])assert.ok(!(key in shared))
  copy=await b.ui('templates',{...shared,name:name+'-copy'})
  await check(b,copy.id,'one')
  const second=await a.ui(path,script('two'),'PATCH')
  assert.equal(second.status,'ready')
  assert.equal(await recipe(),undefined)
  const split={expectedBuild:second.build,build:first.build,percent:100}
  await assert.rejects(()=>a.ui(path+'/canary',{...split,percent:101}),e=>e.status===400)
  await a.ui(path+'/canary',split)
  await check(a,first.id,'one')
  await check(a,first.id,'two','latest')
  await a.ui(path+'/canary',split,'DELETE')
  await check(a,first.id,'two')
  if(process.env.OPENSANDBOX_EXECUTOR!=='kubernetes'){
    const rule=await a.ui(path+'/image-cache',{mode:'predict',expectedBuild:second.build})
    assert.equal(rule.mode,'predict')
    assert.ok(rule.desired>=1)
  }
  console.log('PASS 社区配方、跨工作区导入、换版撤回、灰度分流、固定版本及停止灰度')
}finally{
  if(copy)await b.ui('templates/'+copy.id,undefined,'DELETE')
  await a.ui(path,undefined,'DELETE')
  await Promise.all([a.logout(),b.logout()])
}
