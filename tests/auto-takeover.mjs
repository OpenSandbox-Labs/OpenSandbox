// 同机两节点共享内核，cgroup 按 sid 命名。模拟节点离线时必须一并停止源客体并卸载工作盘。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { existsSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { assert, client, until, sleep } from './runtime.mjs'

const [phase,tmp]=process.argv.slice(2)
const {OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_STATE:state,OPENSANDBOX_NODE:node,OPENSANDBOX_WORKER_PORT:port}=process.env
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(node,'node-a')
const run=join(state,'runs',ns)
const record=join(tmp,'session.json'), stopped=join(tmp,'stopped')
const text=p=>readFileSync(p,'utf8')
const file='/home/user/automatic.txt'
const js=async(box,code)=>(await box.runCode(code,{language:'javascript'})).text
const opts=user=>({...user.opts,requestTimeoutMs:120000,timeoutMs:600000})

function signal(name){
  const [pid,tick]=text(join(run,'worker-node-a.pid')).trim().split(' ')
  assert.match(pid,/^[1-9]\d+$/)
  const proc='/proc/'+pid
  if(name==='SIGCONT' && !existsSync(proc+'/exe'))return
  assert.equal(text(proc+'/stat').split(') ').at(-1).split(' ')[19],tick)
  assert.equal(realpathSync(proc+'/exe'),realpathSync('target/debug/opensandbox'))
  assert.equal(realpathSync(proc+'/cwd'),process.cwd())
  assert.equal(text(proc+'/cmdline').split('\0')[1],'worker')
  const env=text(proc+'/environ').split('\0')
  for(const key of ['OPENSANDBOX_NAMESPACE='+ns,'OPENSANDBOX_NODE=node-a','OPENSANDBOX_WORKER_PORT='+port])assert.ok(env.includes(key))
  process.kill(Number(pid),name)
}

if(phase==='resume'){
  signal('SIGCONT')
  process.exit(0)
}
if(phase==='create'){
  const user=await client()
  const box=await Sandbox.create(opts(user))
  const marker=randomBytes(12).toString('hex')
  writeFileSync(record,JSON.stringify({sid:box.sandboxId,marker}))
  await box.files.write(file,marker)
  assert.equal(await js(box,'let autoProof=41; autoProof'),'41')
  await user.logout()
  process.exit(0)
}
const {sid,marker}=JSON.parse(text(record))
assert.match(sid,/^rl-[a-f0-9]{20}$/)
const dir=n=>join(n==='node-b'?join(tmp,'.state','runs',ns):run,'worker',n)
const runsc=(n,...args)=>execFileSync('.cache/runsc',['--root='+join(dir(n),'runsc'),...args],{encoding:'utf8',timeout:30000})
const present=n=>existsSync(join(dir(n),'runsc')) && (JSON.parse(runsc(n,'list','--format=json'))||[]).some(r=>r.id===sid)
function removeGuest(n){
  if(present(n))runsc(n,'delete','--force',sid)
  assert.ok(!present(n))
  const work=join(dir(n),sid,'work')
  if(existsSync(work) && text('/proc/self/mountinfo').split('\n').some(line=>line.split(' ')[4]===work)){
    assert.equal(realpathSync(work),work)
    execFileSync('/usr/bin/umount',['--',work],{timeout:15000})
  }
}
if(phase==='cleanup'){
  for(const n of ['node-a','node-b'])removeGuest(n)
  process.exit(0)
}
const admin=await client('admin')
const inspect=()=>admin.ui('sandboxes/'+sid)
if(phase==='failover'){
  const initial=await inspect()
  assert.equal(initial.node,'node-a')
  const saved=await until(async()=>{
    await sleep(750)
    const r=await inspect()
    return r.state==='running' && r.checkpoints.length>0 && r.generation>r.checkpoints.at(-1).generation && r
  },'定时捕获并自动恢复',150)
  assert.equal(saved.deadline,initial.deadline)
  assert.equal(saved.last,initial.last)
  assert.ok(present('node-a') && !present('node-b'))
  console.log('PASS 定时检查点已自动恢复，未延长租约或空闲计时')
  writeFileSync(stopped,'1')
  signal('SIGSTOP')
  try {
    await until(async()=>(await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id==='node-a').online===false,'源节点心跳过期',30)
    await sleep(6500)
    assert.equal((await inspect()).node,'node-a')
    assert.ok(!present('node-b'))
    console.log('PASS 心跳过期但旧节点仍持有任期锁，未提前接管')
    removeGuest('node-a')
  } finally {
    signal('SIGKILL')
    rmSync(stopped)
  }
  // 只读管理元数据，不调用 connect 或客户请求触发接管。
  const moved=await until(async()=>{
    await sleep(800)
    const r=await inspect()
    return r.node==='node-b' && r.state==='running' && r
  },'目标节点自动接管',120)
  assert.ok(moved.generation>saved.generation)
  assert.ok(!present('node-a') && present('node-b'))
  console.log('PASS 失联后无需客户请求，第二节点已自动接管')
} else {
  assert.equal(phase,'verify')
  const user=await client()
  assert.equal((await inspect()).node,'node-b')
  assert.ok(!present('node-a') && present('node-b'))
  const box=await Sandbox.connect(sid,opts(user))
  assert.equal(await box.files.read(file),marker)
  assert.equal(await js(box,'++autoProof'),'42')
  assert.equal((await user.quota()).active,1)
  await box.kill()
  await until(async()=>(await user.quota()).active===0,'释放唯一活跃额度')
  await user.logout()
  console.log('PASS 原节点重启后无残留，接管实例工作盘与内存连续，活跃额度只扣一次')
}
await admin.logout()
