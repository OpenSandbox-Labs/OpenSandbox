// 受信的管理机通过 wg-osb 验证 dfdaemon 端口。钩子仅控制无业务实例的测试 Worker 服务。
import {execFileSync} from 'node:child_process'
import {createConnection,isIPv4} from 'node:net'
import {assert,client,until} from '../runtime.mjs'

const [node,host,hook]=process.argv.slice(2)
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_DISTRIBUTION_TEST,'disposable')
assert.match(hook,/^\//)
assert.ok(isIPv4(host)&&/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(host))
assert.match(execFileSync('ip',['route','get',host],{encoding:'utf8'}),/dev wg-osb /)
const admin=await client('admin')
const get=async()=> (await admin.ui('distribution')).nodes.find(n=>n.id===node)
const change=action=>admin.ui('distribution/nodes/'+node,{action})
const enabled=async()=>{
  const n=await get()
  return !n.paused&&n.effective.uploads
}
const run=action=>execFileSync(hook,[action],{timeout:30000,stdio:'ignore'})
const open=port=>new Promise(resolve=>{
  const s=createConnection({port,host})
  const done=v=>{s.destroy();resolve(v)}
  s.setTimeout(800,()=>done(false))
  s.once('connect',()=>done(true)).once('error',()=>done(false))
})
const ports=async v=>(await Promise.all([4000,4005].map(open))).every(state=>state===v)
let paused=false,stopped=false
try{
  assert.ok(await enabled())
  assert.equal((await admin.ui('sandboxes?q='+encodeURIComponent(node))).length,0)
  assert.ok(await ports(true))
  paused=true
  await change('stop')
  await until(async()=>!await enabled() && await ports(false),'停止共享')
  await change('resume')
  paused=false
  await until(async()=>await enabled() && await ports(true),'恢复共享')
  console.log('PASS 远端验证两个分发端口同时停止与恢复')
  stopped=true
  run('stop')
  const start=Date.now()
  await until(()=>ports(false),'租约到期',53)
  run('daemon-alive')
  console.log('PASS Worker 停止后独立守护进程仍存活，两个端口均已关闭',Date.now()-start,'ms')
}finally{
  try{
    if(paused)await change('resume')
    if(stopped){run('start');await until(async()=>await enabled()&&await ports(true),'重启并续租',65)}
  }finally{await admin.logout()}
}
