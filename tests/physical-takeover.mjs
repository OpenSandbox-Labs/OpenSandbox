// 仅由 physical-takeover.sh 在目标 ECS 启动。外部操作者核对云端实例状态后，
// 把对应 request 的内容写入 stop.ack 或 start.ack。脚本本身没有云端关机权限。
import {assert,client,until,sleep} from './runtime.mjs'
import {execFileSync} from 'node:child_process'
import {existsSync,readFileSync,writeFileSync} from 'node:fs'
import {randomBytes} from 'node:crypto'
import {Sandbox} from '@e2b/code-interpreter'

const {OPENSANDBOX_NAMESPACE:ns, PHYSICAL_DIR:dir, PHYSICAL_SOURCE:source}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(source,/^i-[a-z0-9]+$/)
assert.equal(dir,process.cwd()+'/.cache/physical-'+source)
async function power(action){
  const file=dir+'/'+action
  assert.ok(!existsSync(file+'.ack'))
  writeFileSync(file+'.request',source+'\n',{flag:'wx',mode:0o600})
  console.log('WAIT '+action+'.ack')
  await until(async()=>{
    await sleep(1000)
    return existsSync(file+'.ack')&&readFileSync(file+'.ack','utf8').trim()===source
  },action+' 云端确认',600)
}
const user=await client(), admin=await client('admin')
const opts={...user.opts,requestTimeoutMs:120000,timeoutMs:900000}
const file='/home/user/physical.txt', marker=randomBytes(16).toString('hex')
const js=async(box,code)=>(await box.runCode(code,{language:'javascript'})).text
let sid,restore=false
try {
  assert.equal((await user.quota()).active,0)
  const box=await Sandbox.create(opts)
  sid=box.sandboxId
  const inspect=()=>admin.ui('sandboxes/'+sid)
  // 给云端停机确认留出时间，避免实际测试到空闲休眠恢复。
  await user.api("/sandboxes/"+sid,{idleSeconds:900},"PATCH")
  assert.equal((await inspect()).node,'node-a')
  await box.files.write(file,marker)
  assert.equal(await js(box,'let proof=41; proof'),'41')
  execFileSync('target/debug/opensandbox',['worker-up'],{stdio:'inherit'})
  const generation=(await inspect()).generation
  const saved=await until(async()=>{
    const r=await inspect()
    return r.node==='node-a'&&r.state==='running'&&r.checkpoints.at(-1)?.generation>=generation&&r.generation>generation&&r
  },'源机写入后自动检查点',150)
  const usage=async()=>(await user.ui('billing?range=3600')).details
    .filter(r=>r.sid===sid&&r.cpuCount).sort((a,b)=>a.from-b.from)
  const before=(await usage()).reduce((s,r)=>s+r.seconds,0)
  assert.ok(before>0)
  restore=true
  await power('stop')
  // 只读管理元数据，避免客户请求触发恢复。
  await until(async()=>{
    await sleep(1000)
    const r=await inspect()
    return r.node==='node-b'&&r.state==='running'&&r.generation>saved.generation
  },'异机自动接管',240)
  const sourceOffline=async()=>assert.equal((await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id==='node-a').online,false)
  await sourceOffline()
  const next=await Sandbox.connect(sid,opts)
  assert.equal(await next.files.read(file),marker)
  assert.equal(await js(next,'++proof'),'42')
  await next.files.write(file,marker+'-next')
  assert.equal(await next.files.read(file),marker+'-next')
  assert.equal((await user.quota()).active,1)
  const resumed=(await user.ui('billing?range=3600')).to
  await until(async()=>(await usage()).some(r=>r.to>resumed),'接管后新增运行计量')
  const rows=await usage()
  assert.ok(rows.reduce((s,r)=>s+r.seconds,0)>before)
  for(let i=1;i<rows.length;i++)assert.ok(rows[i-1].to<=rows[i].from,'运行计量重叠')
  await sourceOffline()
  await next.kill()
  await until(async()=>(await user.quota()).active===0,'活跃配额释放')
  sid=undefined
} finally {
  try {
    if(restore){
      await power('start')
    }
  } finally {
    if(sid)await user.remove(sid)
    await Promise.all([user.logout(),admin.logout()])
  }
}
console.log('PASS 跨物理机自动接管后文件与内存连续、读写成功、运行计量增长且无重叠')
